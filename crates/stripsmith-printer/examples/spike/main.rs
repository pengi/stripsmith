//! Protocol spike for the Brother PT-P750W over raw TCP, SNMP and IPP.
//!
//! Throwaway tool for phase 0a; see `USAGE`.

mod args;
mod label;
mod net;

use std::io::Write;
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use stripsmith_model::{DeviceProfile, TapeWidth, pt_p750w};
use stripsmith_printer::brother::commands::{
    self, AdvancedMode, CommandMode, Compression, PageKind, VariousMode,
};
use stripsmith_printer::brother::media;
use stripsmith_printer::brother::status::{ERROR1_BITS, ERROR2_BITS, Status, StatusType};
use stripsmith_printer::brother::{self, annotate, page, raster};
use stripsmith_printer::probe::{ipp, snmp};

use args::Args;

const USAGE: &str = "\
spike: Brother PT-P750W protocol spike (phase 0a)

USAGE:
  spike status   --host H [--port 9100] [--raster-mode] [--no-init] [--wait-secs 5]
  spike snmp     --host H [--community public] [--limit 64] [--enterprise-limit 300]
  spike ipp      --host H
  spike print    (--host H --confirm-print | --dump FILE) [JOB OPTIONS]
                 [--pages N | --page-pos only|first|middle|last]
  spike feed-cut (--host H --confirm-print | --dump FILE) [--variant empty|blank|ctrl-z]
                 [--lines N] [--chain] [JOB OPTIONS]
  spike held     (--host H --confirm-print | --dump FILE) --pages N --interval-secs S
                 [JOB OPTIONS]
  spike annotate FILE

JOB OPTIONS:
  --width-mm W         3.5|6|9|12|18|24 (required with --dump; else from status)
  --media-type HEX     ESC i z media type (01 laminated, 03 non-laminated); sets KIND flag
  --length-mm L        label length including both margins (default 15)
  --no-auto-cut        clear ESC i M bit 6 (default: auto cut on)
  --cut-every N        ESC i A n, 1-99 (default 1 when auto cut is on)
  --no-cut-every       omit ESC i A
  --half-cut           ESC i K bit 2
  --chain              chain printing: clear ESC i K bit 3 (default: no chain printing)
  --high-res           ESC i K bit 6, 360 dpi along the tape
  --mirror             ESC i M bit 7
  --special-tape       ESC i K bit 4
  --no-buffer-clearing ESC i K bit 7
  --margin-dots N      ESC i d (default 14, or 28 with --high-res)
  --no-compression     M 00 instead of M 02 (TIFF)
  --no-init            omit the 100 x NULL invalidate and ESC @ at the job start
  --no-status-request  omit ESC i S before the first page
  --status-wait-secs S wait for the ESC i S reply (default 3; a missing reply is a warning)
  --no-ipp-check       skip the IPP media-ready width check before sending (host only)
  --linger-secs S      keep reading status after the last page (default 15)
  --port P             raw port (default 9100)
";

/// Errors of the spike tool.
#[derive(Debug, thiserror::Error)]
pub enum SpikeError {
    #[error("[usage error]: {0}")]
    Usage(String),

    #[error("[io error]: {context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },

    /// Message already carries its `[error code]:` prefix.
    #[error("{0}")]
    Protocol(String),

    #[error(transparent)]
    Brother(#[from] brother::Error),

    #[error("[printer error]: {0}")]
    Printer(String),

    #[error(transparent)]
    Lib(#[from] stripsmith_printer::Error),
}

impl SpikeError {
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

/// Returns the profile the spike speaks: the PT-P750W it was written for.
fn profile() -> DeviceProfile {
    pt_p750w()
}

/// Formats bytes as space-separated hex.
pub fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), SpikeError> {
    let mut items: Vec<String> = std::env::args().skip(1).collect();
    if items.is_empty() || items.iter().any(|a| a == "--help" || a == "-h") {
        print!("{USAGE}");
        return Ok(());
    }
    let cmd = items.remove(0);
    let mut a = Args::new(items);
    match cmd.as_str() {
        "status" => cmd_status(a),
        "snmp" => cmd_snmp(a),
        "ipp" => cmd_ipp(a),
        "print" => cmd_print(a),
        "feed-cut" => cmd_feed_cut(a),
        "held" => cmd_held(a),
        "annotate" => {
            let path = a
                .positional()
                .ok_or_else(|| SpikeError::Usage("Missing dump file argument".into()))?;
            a.finish()?;
            let bytes = std::fs::read(&path)
                .map_err(|e| SpikeError::io(format!("Cannot read `{path}`"), e))?;
            print_listing(&bytes, &[]);
            Ok(())
        }
        other => Err(SpikeError::Usage(format!("Unknown command `{other}`"))),
    }
}

// ---------------------------------------------------------------- status

fn require_host(a: &mut Args) -> Result<String, SpikeError> {
    a.value("host")?
        .ok_or_else(|| SpikeError::Usage("Missing `--host`".into()))
}

fn cmd_status(mut a: Args) -> Result<(), SpikeError> {
    let host = require_host(&mut a)?;
    let port = a.parse("port")?.unwrap_or(9100);
    let raster_mode = a.flag("raster-mode");
    let no_init = a.flag("no-init");
    let wait: u64 = a.parse("wait-secs")?.unwrap_or(5);
    a.finish()?;
    let mut s = net::connect(&host, port)?;
    s.set_read_timeout(Some(Duration::from_secs(wait.max(1))))
        .map_err(|e| SpikeError::io("Cannot set read timeout", e))?;
    let mut req = if no_init {
        Vec::new()
    } else {
        page::job_start(profile().protocol.invalidate_bytes as usize)
    };
    if raster_mode {
        req.extend_from_slice(&commands::switch_command_mode(CommandMode::Raster));
    }
    let status = query_status_with(&mut s, req)?;
    print_status(&status);
    let _ = s.shutdown(Shutdown::Both);
    Ok(())
}

/// Sends (invalidate + ESC @ +) ESC i S and reads the 32-byte reply.
fn query_status(s: &mut TcpStream, init: bool) -> Result<Status, SpikeError> {
    let req = if init {
        page::job_start(profile().protocol.invalidate_bytes as usize)
    } else {
        Vec::new()
    };
    query_status_with(s, req)
}

/// Sends `prefix` followed by ESC i S and reads the 32-byte reply.
fn query_status_with(s: &mut TcpStream, mut req: Vec<u8>) -> Result<Status, SpikeError> {
    req.extend_from_slice(&commands::STATUS_REQUEST);
    println!(
        "sending: {}",
        annotate::annotate(&req, &profile().protocol)
            .iter()
            .map(|i| i.text.as_str())
            .collect::<Vec<_>>()
            .join(" + ")
    );
    s.write_all(&req)
        .map_err(|e| SpikeError::io("Cannot send status request", e))?;
    let t0 = Instant::now();
    let (bytes, err) = net::read_up_to(s, brother::status::STATUS_LEN);
    let ms = t0.elapsed().as_millis();
    println!("status reply: {} bytes after {ms} ms", bytes.len());
    println!("raw: {}", hex(&bytes));
    if bytes.len() < brother::status::STATUS_LEN {
        let why = match err {
            Some(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                "timed out".to_owned()
            }
            Some(e) => e.to_string(),
            None => String::new(),
        };
        return Err(SpikeError::Printer(format!(
            "Missing status reply: got {} of 32 bytes after {ms} ms, {why}",
            bytes.len()
        )));
    }
    Ok(Status::decode(&bytes)?)
}

/// Returns a one-line summary of a status block.
pub fn status_summary(s: &Status) -> String {
    let errors = s.errors();
    format!(
        "{} | {} | errors [{}] | width {} mm | {} | tape {} | text {} | notification {}",
        s.status_type,
        s.phase,
        errors.join(", "),
        s.media_width_mm,
        s.media_type,
        s.tape_colour,
        s.text_colour,
        s.notification
    )
}

fn print_status(s: &Status) {
    let r = &s.raw;
    let flag_list = |byte: u8, table: &[(u8, &str)]| -> String {
        let names: Vec<String> = (0..8)
            .filter(|b| byte & (1 << b) != 0)
            .map(|b| {
                table
                    .iter()
                    .find(|(m, _)| *m == 1 << b)
                    .map_or_else(|| format!("bit {b} (not used)"), |(_, n)| (*n).to_owned())
            })
            .collect();
        if names.is_empty() {
            "none".into()
        } else {
            names.join(", ")
        }
    };
    let rows: Vec<(usize, &str, String)> = vec![
        (0, "Print head mark", format!("{:02X}h", r[0])),
        (1, "Size", format!("{:02X}h", r[1])),
        (
            2,
            "Brother code",
            format!("{:02X}h ({:?})", r[2], char::from(r[2])),
        ),
        (
            3,
            "Series code",
            format!("{:02X}h ({:?})", r[3], char::from(r[3])),
        ),
        (4, "Model code", s.model.to_string()),
        (
            5,
            "Country code",
            format!("{:02X}h ({:?})", r[5], char::from(r[5])),
        ),
        (6, "Reserved", format!("{:02X}h", r[6])),
        (7, "Reserved", format!("{:02X}h", r[7])),
        (
            8,
            "Error information 1",
            format!("{:02X}h: {}", s.error1, flag_list(s.error1, &ERROR1_BITS)),
        ),
        (
            9,
            "Error information 2",
            format!("{:02X}h: {}", s.error2, flag_list(s.error2, &ERROR2_BITS)),
        ),
        (10, "Media width", format!("{} mm", s.media_width_mm)),
        (11, "Media type", s.media_type.to_string()),
        (
            12,
            "Number of colors",
            format!("{:02X}h", s.number_of_colours),
        ),
        (13, "Fonts", format!("{:02X}h", s.fonts)),
        (14, "Reserved", format!("{:02X}h", r[14])),
        (
            15,
            "Mode",
            format!("{:02X}h ({:?})", s.mode, VariousMode::from_byte(s.mode)),
        ),
        (16, "Density", format!("{:02X}h", s.density)),
        (17, "Media length", format!("{} mm", s.media_length)),
        (18, "Status type", s.status_type.to_string()),
        (19, "Phase type", format!("{:02X}h", s.phase.phase_type)),
        (
            20,
            "Phase number",
            format!("{} ({})", s.phase.number, s.phase.name()),
        ),
        (22, "Notification number", s.notification.to_string()),
        (23, "Expansion area", format!("{:02X}h", s.expansion_area)),
        (24, "Tape color information", s.tape_colour.to_string()),
        (25, "Text color information", s.text_colour.to_string()),
        (26, "Hardware settings", hex(&s.hardware_settings)),
        (30, "Reserved", format!("{:02X}h", r[30])),
        (31, "Reserved", format!("{:02X}h", r[31])),
    ];
    for (off, name, value) in rows {
        println!("  [{off:2}] {name:<24} {value}");
    }
    let p = profile();
    match media::tape_by_status_width(Some(&p), s.media_width_mm) {
        Some(t) => println!(
            "  => TZe {} mm: print area {} pins, pins {}..{} of {}",
            t.width_mm,
            t.pin_count,
            t.pin_offset,
            t.pin_offset + t.pin_count - 1,
            p.head_pins
        ),
        None => println!("  => no TZe geometry for width {} mm", s.media_width_mm),
    }
}

// ---------------------------------------------------------------- snmp

fn cmd_snmp(mut a: Args) -> Result<(), SpikeError> {
    let host = require_host(&mut a)?;
    let community = a.value("community")?.unwrap_or_else(|| "public".into());
    let limit: usize = a.parse("limit")?.unwrap_or(64);
    let ent_limit: usize = a.parse("enterprise-limit")?.unwrap_or(300);
    a.finish()?;

    let sys_descr = snmp::parse_oid("1.3.6.1.2.1.1.1.0")?;
    let mut client = None;
    for version in [snmp::Version::V2c, snmp::Version::V1] {
        let mut c = snmp::Client::new(&host, &community, version, Duration::from_secs(3))?;
        match c.get(std::slice::from_ref(&sys_descr)) {
            Ok(r) => {
                println!("SNMP {version:?} reply: error-status {}", r.error_status);
                client = Some(c);
                break;
            }
            Err(e) => eprintln!("{e}"),
        }
    }
    let Some(mut c) = client else {
        return Err(SpikeError::Printer(format!(
            "Missing SNMP reply from {host}:161 (v2c and v1)"
        )));
    };

    let scalars = [
        ("sysDescr", "1.3.6.1.2.1.1.1.0"),
        ("sysObjectID", "1.3.6.1.2.1.1.2.0"),
        ("sysUpTime", "1.3.6.1.2.1.1.3.0"),
        ("sysName", "1.3.6.1.2.1.1.5.0"),
        ("sysLocation", "1.3.6.1.2.1.1.6.0"),
        ("hrDeviceDescr.1", "1.3.6.1.2.1.25.3.2.1.3.1"),
        (
            "hrDeviceStatus.1 (1 unknown 2 running 3 warning 4 testing 5 down)",
            "1.3.6.1.2.1.25.3.2.1.5.1",
        ),
        (
            "hrPrinterStatus.1 (1 other 2 unknown 3 idle 4 printing 5 warmup)",
            "1.3.6.1.2.1.25.3.5.1.1.1",
        ),
        ("hrPrinterDetectedErrorState.1", "1.3.6.1.2.1.25.3.5.1.2.1"),
        ("prtGeneralPrinterName.1", "1.3.6.1.2.1.43.5.1.1.16.1"),
    ];
    println!("\n== scalars");
    let mut enterprise = None;
    for (name, oid) in scalars {
        let o = snmp::parse_oid(oid)?;
        match c.get(&[o]) {
            Ok(r) => {
                for (got, v) in &r.varbinds {
                    println!("{name} {} = {v}", snmp::oid_str(got));
                    if name == "sysObjectID"
                        && let snmp::Value::Oid(id) = v
                        && id.len() >= 7
                        && id.starts_with(&[1, 3, 6, 1, 4, 1])
                    {
                        enterprise = Some(id[..7].to_vec());
                    }
                }
                if r.error_status != 0 {
                    println!(
                        "{name}: error-status {} index {}",
                        r.error_status, r.error_index
                    );
                }
            }
            Err(e) => println!("{name}: {e}"),
        }
    }

    // RFC 2790 hrDevice/hrPrinter tables and RFC 3805 Printer MIB groups.
    let walks = [
        ("hrDeviceTable", "1.3.6.1.2.1.25.3.2.1"),
        ("hrPrinterTable", "1.3.6.1.2.1.25.3.5.1"),
        ("prtGeneralTable", "1.3.6.1.2.1.43.5.1.1"),
        ("prtInputTable", "1.3.6.1.2.1.43.8.2.1"),
        ("prtMarkerTable", "1.3.6.1.2.1.43.10.2.1"),
        ("prtMarkerSuppliesTable", "1.3.6.1.2.1.43.11.1.1"),
        ("prtMarkerColorantTable", "1.3.6.1.2.1.43.12.1.1"),
        ("prtConsoleDisplayBufferTable", "1.3.6.1.2.1.43.16.5.1"),
        ("prtAlertTable", "1.3.6.1.2.1.43.18.1.1"),
    ];
    for (name, oid) in walks {
        walk_print(&mut c, name, &snmp::parse_oid(oid)?, limit);
    }
    match enterprise {
        Some(prefix) => walk_print(
            &mut c,
            "enterprise subtree of sysObjectID",
            &prefix,
            ent_limit,
        ),
        None => println!("\n== enterprise subtree: sysObjectID not available"),
    }
    Ok(())
}

fn walk_print(c: &mut snmp::Client, name: &str, prefix: &[u32], limit: usize) {
    println!("\n== {name} ({})", snmp::oid_str(prefix));
    match c.walk(prefix, limit) {
        Ok((rows, complete)) => {
            for (oid, v) in &rows {
                println!("{} = {v}", snmp::oid_str(oid));
            }
            let end = if complete {
                "end of subtree"
            } else {
                "limit reached"
            };
            println!("-- {} entries, {end}", rows.len());
        }
        Err(e) => println!("{e}"),
    }
}

// ---------------------------------------------------------------- ipp

fn cmd_ipp(mut a: Args) -> Result<(), SpikeError> {
    let host = require_host(&mut a)?;
    a.finish()?;
    let wanted = [
        "printer-state",
        "printer-state-reasons",
        "printer-state-message",
        "media-ready",
        "media-col-ready",
        "media-default",
        "printer-make-and-model",
    ];
    let mut any_ok = false;
    for path in ["/ipp/print", "/ipp"] {
        let client = ipp::IppClient {
            path: path.to_owned(),
            ..ipp::IppClient::new(&host)
        };
        println!("\n== Get-Printer-Attributes {}", client.printer_uri());
        let payload = match client.fetch_raw(&["all", "media-col-ready", "media-ready"]) {
            Ok(r) => r,
            Err(e) => {
                println!("{e}");
                continue;
            }
        };
        println!("HTTP 200, {} body bytes", payload.len());
        let resp = match ipp::decode_response(&payload) {
            Ok(r) => r,
            Err(e) => {
                println!("{e}");
                println!("body: {}", hex(&payload[..payload.len().min(256)]));
                continue;
            }
        };
        any_ok = true;
        println!(
            "IPP {}.{} status-code {:#06x}, {} attributes",
            resp.version.0,
            resp.version.1,
            resp.code,
            resp.groups
                .iter()
                .map(|g| g.attributes.len())
                .sum::<usize>()
        );
        for (group, attr) in resp
            .groups
            .iter()
            .flat_map(|g| g.attributes.iter().map(move |a| (g.tag, a)))
        {
            let v = join_values(&attr.values);
            let v = if v.len() > 300 {
                format!("{}...", &v[..v.floor_char_boundary(300)])
            } else {
                v
            };
            println!("  [g{group:02X}] {} = {v}", attr.name);
        }
        println!("-- selected:");
        for name in wanted {
            match resp.get(name) {
                Some(attr) => {
                    let mut v = join_values(&attr.values);
                    if name == "printer-state" {
                        // RFC 8011 section 5.4.11: 3 idle, 4 processing, 5 stopped.
                        let label = match v.as_str() {
                            "3" => " (idle)",
                            "4" => " (processing)",
                            "5" => " (stopped)",
                            _ => "",
                        };
                        v.push_str(label);
                    }
                    println!("  {name} = {v}");
                }
                None => println!("  {name}: absent"),
            }
        }
    }
    if any_ok {
        let w = media_ready_width(&host)?;
        println!("\nloaded tape width code (as used by print --host): {w} mm");
        Ok(())
    } else {
        Err(SpikeError::Printer(format!(
            "Missing IPP response from {host}:631"
        )))
    }
}

fn join_values(values: &[ipp::IppValue]) -> String {
    values
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Returns the loaded tape width as a status width code (3.5 mm as 4) from
/// the library's IPP probe.
fn media_ready_width(host: &str) -> Result<u8, SpikeError> {
    let st = ipp::IppClient::new(host).probe()?;
    let mm = st.loaded_width_mm.ok_or_else(|| {
        SpikeError::Printer(format!(
            "Missing IPP loaded media width ({})",
            st.media_name.as_deref().unwrap_or("no media-ready")
        ))
    })?;
    // 3.5 mm tape reports width code 4 in the raster status (p. 27).
    Ok(mm.round() as u8)
}

// ---------------------------------------------------------------- jobs

enum Target {
    Host { host: String, port: u16 },
    Dump(PathBuf),
}

fn parse_target(a: &mut Args) -> Result<Target, SpikeError> {
    let host = a.value("host")?;
    let dump = a.value("dump")?;
    let port = a.parse("port")?.unwrap_or(9100);
    let confirm = a.flag("confirm-print");
    match (host, dump) {
        (Some(host), None) if confirm => Ok(Target::Host { host, port }),
        (Some(_), None) => Err(SpikeError::Usage(
            "Missing `--confirm-print`: command sends print data and uses tape".into(),
        )),
        (None, Some(d)) => Ok(Target::Dump(PathBuf::from(d))),
        (None, None) => Err(SpikeError::Usage("Missing `--host` or `--dump`".into())),
        (Some(_), Some(_)) => Err(SpikeError::Usage(
            "Invalid arguments: `--host` and `--dump` together".into(),
        )),
    }
}

struct JobOpts {
    width_mm: Option<u8>,
    media_type: Option<u8>,
    length_mm: f64,
    auto_cut: bool,
    cut_every: Option<u8>,
    half_cut: bool,
    chain: bool,
    high_res: bool,
    mirror: bool,
    special_tape: bool,
    no_buffer_clearing: bool,
    margin_dots: u16,
    compression: Compression,
    init: bool,
    status_request: bool,
    status_wait: Duration,
    ipp_check: bool,
    linger: Duration,
}

fn parse_width(s: &str) -> Result<u8, SpikeError> {
    let code = match s {
        "3.5" | "4" => 4,
        other => other
            .parse::<u8>()
            .map_err(|_| SpikeError::Usage(format!("Invalid tape width `{other}`")))?,
    };
    media::tape_by_status_width(Some(&profile()), code)
        .and_then(|t| t.status_width_code)
        .ok_or(SpikeError::Brother(brother::Error::UnknownTapeWidth(code)))
}

fn parse_hex_u8(s: &str) -> Result<u8, SpikeError> {
    u8::from_str_radix(s.trim_start_matches("0x").trim_end_matches('h'), 16)
        .map_err(|_| SpikeError::Usage(format!("Invalid hex byte `{s}`")))
}

fn parse_job_opts(a: &mut Args) -> Result<JobOpts, SpikeError> {
    let width_mm = a
        .value("width-mm")?
        .as_deref()
        .map(parse_width)
        .transpose()?;
    let media_type = a
        .value("media-type")?
        .as_deref()
        .map(parse_hex_u8)
        .transpose()?;
    let length_mm = a.parse("length-mm")?.unwrap_or(15.0);
    let auto_cut = !a.flag("no-auto-cut");
    let no_cut_every = a.flag("no-cut-every");
    let cut_every: Option<u8> = a.parse("cut-every")?;
    if let Some(n) = cut_every
        && !(1..=99).contains(&n)
    {
        return Err(SpikeError::Usage(format!(
            "Invalid `--cut-every` {n}: expected 1-99"
        )));
    }
    let cut_every = match (no_cut_every, cut_every) {
        (true, _) => None,
        (false, Some(n)) => Some(n),
        (false, None) if auto_cut => Some(1),
        (false, None) => None,
    };
    let high_res = a.flag("high-res");
    let profile_limits = profile().protocol.limits;
    let limits = if high_res {
        profile_limits
            .margin_high_res
            .unwrap_or(profile_limits.margin)
    } else {
        profile_limits.margin
    };
    let margin_dots: u16 = a.parse("margin-dots")?.unwrap_or(limits.min as u16);
    if !(limits.min..=limits.max).contains(&u32::from(margin_dots)) {
        eprintln!(
            "warning: margin {margin_dots} dots outside the manual's range {}..{} (p. 17)",
            limits.min, limits.max
        );
    }
    Ok(JobOpts {
        width_mm,
        media_type,
        length_mm,
        auto_cut,
        cut_every,
        half_cut: a.flag("half-cut"),
        chain: a.flag("chain"),
        high_res,
        mirror: a.flag("mirror"),
        special_tape: a.flag("special-tape"),
        no_buffer_clearing: a.flag("no-buffer-clearing"),
        margin_dots,
        compression: if a.flag("no-compression") {
            Compression::None
        } else {
            Compression::Tiff
        },
        init: !a.flag("no-init"),
        status_request: !a.flag("no-status-request"),
        status_wait: Duration::from_secs(a.parse("status-wait-secs")?.unwrap_or(3)),
        ipp_check: !a.flag("no-ipp-check"),
        linger: Duration::from_secs(a.parse("linger-secs")?.unwrap_or(15)),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PagePos {
    Only,
    First,
    Middle,
    Last,
}

impl PagePos {
    fn parse(s: &str) -> Result<Self, SpikeError> {
        match s {
            "only" => Ok(Self::Only),
            "first" => Ok(Self::First),
            "middle" | "other" => Ok(Self::Middle),
            "last" => Ok(Self::Last),
            other => Err(SpikeError::Usage(format!(
                "Invalid page position `{other}`"
            ))),
        }
    }

    /// Returns (ESC i z n9, ends with Control-Z). The PT-P750W has no
    /// last-page value.
    fn flags(self) -> (PageKind, bool) {
        match self {
            Self::Only => (PageKind::Starting, true),
            Self::First => (PageKind::Starting, false),
            Self::Middle => (PageKind::Other, false),
            Self::Last => (PageKind::Other, true),
        }
    }

    fn sequence(n: usize) -> Vec<Self> {
        (0..n)
            .map(|i| match (i, n) {
                (_, 1) => Self::Only,
                (0, _) => Self::First,
                (i, n) if i + 1 == n => Self::Last,
                _ => Self::Middle,
            })
            .collect()
    }
}

/// Media resolved for the job: from the status reply or the options.
struct Media {
    tape: TapeWidth,
    media_type: Option<u8>,
}

fn page_settings(o: &JobOpts, m: &Media, pos: PagePos) -> page::PageSettings {
    let (page, last_page) = pos.flags();
    page::PageSettings {
        media_type: m.media_type.unwrap_or(0),
        check_media_type: m.media_type.is_some(),
        width_mm: m.tape.status_width_code.unwrap_or(0),
        page,
        various: VariousMode {
            auto_cut: o.auto_cut,
            mirror: o.mirror,
        },
        cut_every: o.cut_every,
        advanced: AdvancedMode {
            half_cut: o.half_cut,
            no_chain_printing: !o.chain,
            special_tape: o.special_tape,
            high_resolution: o.high_res,
            no_buffer_clearing: o.no_buffer_clearing,
        },
        margin_dots: o.margin_dots,
        compression: Some(o.compression),
        raster_command: profile().protocol.raster_command,
        last_page,
    }
}

/// Builds the raster lines of the test label for page `page_no`.
fn label_lines(o: &JobOpts, tape: &TapeWidth, page_no: usize) -> Result<Vec<Vec<u8>>, SpikeError> {
    let p = profile();
    let l = p.protocol.limits;
    let (dpi, limits) = match (o.high_res, p.high_res_dpi_x, l.length_high_res) {
        (true, Some(dpi), Some(limits)) => (dpi, limits),
        _ => (p.dpi_x, l.length),
    };
    let total = media::mm_to_dots(o.length_mm, dpi);
    if total < limits.min {
        eprintln!(
            "warning: label {total} dots shorter than the manual's minimum {} dots (p. 18)",
            limits.min
        );
    }
    let lines = total.saturating_sub(2 * u32::from(o.margin_dots)).max(1) as usize;
    let scale = if o.high_res { 2 } else { 1 };
    let bmp = label::test_bitmap(tape.pin_count as usize, lines, page_no, scale);
    let line_bytes = p.protocol.line_bytes as usize;
    bmp.iter()
        .map(|row| raster::place_row(tape, line_bytes, row).map_err(SpikeError::from))
        .collect()
}

/// Opens the job: on a host, connects and (optionally) queries the status;
/// for a dump, starts the byte buffer. Returns the connection, the bytes
/// written so far (dump) and the media.
struct Session {
    conn: Option<TcpStream>,
    dump: Vec<u8>,
    media: Media,
    t0: Instant,
}

fn open_session(target: &Target, o: &JobOpts) -> Result<Session, SpikeError> {
    let t0 = Instant::now();
    match target {
        Target::Dump(_) => {
            let w = o.width_mm.ok_or_else(|| {
                SpikeError::Usage("Missing `--width-mm` (required with `--dump`)".into())
            })?;
            let tape = media::tape_by_status_width(Some(&profile()), w)
                .ok_or(brother::Error::UnknownTapeWidth(w))?;
            let mut dump = if o.init {
                page::job_start(profile().protocol.invalidate_bytes as usize)
            } else {
                Vec::new()
            };
            if o.status_request {
                dump.extend_from_slice(&commands::STATUS_REQUEST);
            }
            Ok(Session {
                conn: None,
                dump,
                media: Media {
                    tape,
                    media_type: o.media_type,
                },
                t0,
            })
        }
        Target::Host { host, port } => {
            // The raw port did not answer ESC i S in the spike (the p. 22
            // command list marks it unsupported on the PT-P750W), so the
            // loaded tape is checked over IPP before any print data is sent.
            let ipp_width = if o.ipp_check {
                let w = media_ready_width(host)?;
                println!("IPP media-ready: {w} mm");
                Some(w)
            } else {
                None
            };
            let mut s = net::connect(host, *port)?;
            s.set_write_timeout(Some(Duration::from_secs(60)))
                .map_err(|e| SpikeError::io("Cannot set write timeout", e))?;
            s.set_read_timeout(Some(o.status_wait))
                .map_err(|e| SpikeError::io("Cannot set read timeout", e))?;
            let mut media_type = o.media_type;
            let status = if o.status_request {
                match query_status(&mut s, o.init) {
                    Ok(st) => Some(st),
                    Err(SpikeError::Printer(msg)) => {
                        println!("warning: {msg}; continuing without status");
                        None
                    }
                    Err(e) => return Err(e),
                }
            } else {
                if o.init {
                    s.write_all(&page::job_start(
                        profile().protocol.invalidate_bytes as usize,
                    ))
                    .map_err(|e| SpikeError::io("Cannot send job start", e))?;
                }
                None
            };
            let mut widths: Vec<(&str, u8)> = Vec::new();
            if let Some(w) = o.width_mm {
                widths.push(("--width-mm", w));
            }
            if let Some(w) = ipp_width {
                widths.push(("IPP media-ready", w));
            }
            if let Some(st) = &status {
                println!("status: {}", status_summary(st));
                let errors = st.errors();
                if !errors.is_empty() {
                    return Err(SpikeError::Printer(format!(
                        "Printer reports errors: {}",
                        errors.join(", ")
                    )));
                }
                widths.push(("status", st.media_width_mm));
                media_type = media_type.or(Some(st.media_type.code()));
            }
            let Some(&(_, width)) = widths.first() else {
                return Err(SpikeError::Usage(
                    "Missing tape width: give `--width-mm` or allow the IPP check".into(),
                ));
            };
            if let Some((src, w)) = widths.iter().find(|(_, w)| *w != width) {
                return Err(SpikeError::Printer(format!(
                    "Invalid tape width: {} gives {width} mm, {src} gives {w} mm",
                    widths[0].0
                )));
            }
            let tape = media::tape_by_status_width(Some(&profile()), width)
                .ok_or(brother::Error::UnknownTapeWidth(width))?;
            Ok(Session {
                conn: Some(s),
                dump: Vec::new(),
                media: Media { tape, media_type },
                t0,
            })
        }
    }
}

impl Session {
    fn stamp(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    fn send(&mut self, bytes: &[u8], what: &str) -> Result<(), SpikeError> {
        match &mut self.conn {
            None => {
                self.dump.extend_from_slice(bytes);
                Ok(())
            }
            Some(s) => {
                let t = Instant::now();
                s.write_all(bytes).and_then(|()| s.flush()).map_err(|e| {
                    SpikeError::io(
                        format!(
                            "Cannot send {what} at t={:.2}s",
                            self.t0.elapsed().as_secs_f64()
                        ),
                        e,
                    )
                })?;
                println!(
                    "[t={:7.2}s] sent {what}: {} bytes in {} ms",
                    self.stamp(),
                    bytes.len(),
                    t.elapsed().as_millis()
                );
                Ok(())
            }
        }
    }
}

fn cmd_print(mut a: Args) -> Result<(), SpikeError> {
    let target = parse_target(&mut a)?;
    let o = parse_job_opts(&mut a)?;
    let pages: Option<usize> = a.parse("pages")?;
    let pos = a
        .value("page-pos")?
        .as_deref()
        .map(PagePos::parse)
        .transpose()?;
    a.finish()?;
    let positions = match (pages, pos) {
        (Some(_), Some(_)) => {
            return Err(SpikeError::Usage(
                "Invalid arguments: `--pages` and `--page-pos` together".into(),
            ));
        }
        (Some(0), None) => return Err(SpikeError::Usage("Invalid `--pages` 0".into())),
        (Some(n), None) => PagePos::sequence(n),
        (None, p) => vec![p.unwrap_or(PagePos::Only)],
    };
    run_pages(&target, &o, &positions, Duration::ZERO)
}

fn cmd_held(mut a: Args) -> Result<(), SpikeError> {
    let target = parse_target(&mut a)?;
    let o = parse_job_opts(&mut a)?;
    let pages: usize = a
        .parse("pages")?
        .ok_or_else(|| SpikeError::Usage("Missing `--pages`".into()))?;
    let interval: u64 = a
        .parse("interval-secs")?
        .ok_or_else(|| SpikeError::Usage("Missing `--interval-secs`".into()))?;
    a.finish()?;
    if pages == 0 {
        return Err(SpikeError::Usage("Invalid `--pages` 0".into()));
    }
    run_pages(
        &target,
        &o,
        &PagePos::sequence(pages),
        Duration::from_secs(interval),
    )
}

/// Sends or dumps the pages, pausing `interval` between pages on a host.
fn run_pages(
    target: &Target,
    o: &JobOpts,
    positions: &[PagePos],
    interval: Duration,
) -> Result<(), SpikeError> {
    let mut session = open_session(target, o)?;
    let monitor = match &session.conn {
        Some(s) => Some(net::Monitor::spawn(s, session.t0)?),
        None => None,
    };
    let mut marks = Vec::new();
    let n = positions.len();
    let mut result = Ok(());
    for (i, &pos) in positions.iter().enumerate() {
        let lines = label_lines(o, &session.media.tape, i + 1)?;
        let bytes = page::encode_page(&page_settings(o, &session.media, pos), &lines);
        marks.push((
            session.dump.len(),
            format!(
                "---- page {}/{n} ({pos:?}), {} raster lines",
                i + 1,
                lines.len()
            ),
        ));
        if let Err(e) = session.send(&bytes, &format!("page {}/{n} ({pos:?})", i + 1)) {
            result = Err(e);
            break;
        }
        if i + 1 < n && !interval.is_zero() {
            marks.push((
                session.dump.len(),
                format!("---- pause {} s (held connection)", interval.as_secs()),
            ));
            if session.conn.is_some() {
                thread::sleep(interval);
            }
        }
    }
    finish_session(target, session, monitor, o.linger, &marks)?;
    result
}

fn finish_session(
    target: &Target,
    mut session: Session,
    monitor: Option<net::Monitor>,
    linger: Duration,
    marks: &[(usize, String)],
) -> Result<(), SpikeError> {
    match target {
        Target::Dump(path) => {
            std::fs::write(path, &session.dump)
                .map_err(|e| SpikeError::io(format!("Cannot write `{}`", path.display()), e))?;
            println!("wrote {} bytes to {}", session.dump.len(), path.display());
            print_listing(&session.dump, marks);
        }
        Target::Host { .. } => {
            println!(
                "[t={:7.2}s] reading status for {} s",
                session.stamp(),
                linger.as_secs()
            );
            thread::sleep(linger);
            let seen = monitor.map(net::Monitor::finish).unwrap_or_default();
            let completed = seen
                .iter()
                .filter(|s| s.status_type == StatusType::PrintingCompleted)
                .count();
            let errors = seen
                .iter()
                .filter(|s| s.status_type == StatusType::ErrorOccurred)
                .count();
            println!(
                "[t={:7.2}s] {} status blocks received: {completed} printing completed, {errors} error occurred",
                session.stamp(),
                seen.len()
            );
            if let Some(s) = session.conn.take() {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- feed-cut

fn cmd_feed_cut(mut a: Args) -> Result<(), SpikeError> {
    let target = parse_target(&mut a)?;
    let mut o = parse_job_opts(&mut a)?;
    let variant = a.value("variant")?.unwrap_or_else(|| "empty".into());
    let blank_lines: usize = a
        .parse("lines")?
        .unwrap_or(profile().protocol.limits.length.min as usize);
    a.finish()?;
    // Feeding and cutting after the last label needs "no chain printing"
    // (ESC i K bit 3, p. 33) and auto cut (ESC i M bit 6). `--chain` keeps
    // chain printing on instead: a blank page longer than the head-to-cutter
    // distance then cuts the waiting label while the blank stays in the
    // printer (verification run 4).
    o.auto_cut = true;
    if o.cut_every.is_none() {
        o.cut_every = Some(1);
    }
    let mut session = open_session(&target, &o)?;
    let monitor = match &session.conn {
        Some(s) => Some(net::Monitor::spawn(s, session.t0)?),
        None => None,
    };
    let bytes = match variant.as_str() {
        "empty" => {
            page::encode_page::<Vec<u8>>(&page_settings(&o, &session.media, PagePos::Only), &[])
        }
        "blank" => {
            let lines = vec![vec![0u8; profile().protocol.line_bytes as usize]; blank_lines];
            page::encode_page(&page_settings(&o, &session.media, PagePos::Only), &lines)
        }
        "ctrl-z" => {
            let s = page_settings(&o, &session.media, PagePos::Only);
            let mut b = commands::switch_command_mode(CommandMode::Raster).to_vec();
            b.extend_from_slice(&s.various.encode());
            b.extend_from_slice(&s.advanced.encode());
            b.push(commands::PRINT_WITH_FEED);
            b
        }
        other => {
            return Err(SpikeError::Usage(format!(
                "Unknown feed-cut variant `{other}`"
            )));
        }
    };
    let marks = vec![(
        session.dump.len(),
        format!("---- feed-cut variant `{variant}`"),
    )];
    let result = session.send(&bytes, &format!("feed-cut ({variant})"));
    finish_session(&target, session, monitor, o.linger, &marks)?;
    result
}

// ---------------------------------------------------------------- listing

fn print_listing(stream: &[u8], marks: &[(usize, String)]) {
    let mut marks = marks.iter().peekable();
    for item in annotate::annotate(stream, &profile().protocol) {
        while let Some((off, text)) = marks.peek() {
            if *off > item.range.start {
                break;
            }
            println!("{text}");
            marks.next();
        }
        let bytes = &stream[item.range.clone()];
        let hex_col = if bytes.len() > 20 && bytes.iter().all(|&b| b == bytes[0]) {
            format!("{:02X} x{}", bytes[0], bytes.len())
        } else if bytes.len() > 24 {
            format!("{} ...", hex(&bytes[..24]))
        } else {
            hex(bytes)
        };
        match &item.pins {
            Some(pins) => println!(
                "{:06X}  |{pins}|  {}  [{hex_col}]",
                item.range.start, item.text
            ),
            None => println!("{:06X}  {hex_col:<60}  {}", item.range.start, item.text),
        }
    }
}
