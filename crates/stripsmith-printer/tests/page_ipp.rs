//! Page job flow against an in-process IPP responder on 127.0.0.1: request
//! bytes, media fallback, format choice, job polling and CUPS listing.

#[path = "support/responder.rs"]
mod responder;

use std::time::Duration;

use responder::{Responder, Seen, reply};

use stripsmith_model::Bitmap;
use stripsmith_printer::Error;
use stripsmith_printer::ipp::{Endpoint, Group, IppValue, Message, UNIT_DPI, group, op};
use stripsmith_printer::page::{
    DocumentFormat, JobMedia, JobState, Margins, PageScaling, RasterType, cups,
};

fn kw(v: &[&str]) -> Vec<IppValue> {
    v.iter().map(|s| IppValue::Keyword((*s).into())).collect()
}

fn res(d: i32) -> IppValue {
    IppValue::Resolution {
        x: d,
        y: d,
        unit: UNIT_DPI,
    }
}

/// Printer attributes like ippeveprinter's; `formats` sets
/// document-format-supported, `media_col` whether media-col is accepted.
fn printer_reply(formats: &[&str], media_col: bool) -> Message {
    let mut m = reply(0);
    let g = m.group_mut(group::PRINTER);
    g.push(
        "printer-make-and-model",
        vec![IppValue::Text("Test Page Printer".into())],
    );
    g.push("printer-state", vec![IppValue::Enum(3)]);
    g.push("printer-state-reasons", kw(&["none"]));
    g.push(
        "document-format-supported",
        formats
            .iter()
            .map(|f| IppValue::MimeMediaType((*f).into()))
            .collect(),
    );
    g.push("media-supported", kw(&["iso_a6_105x148mm"]));
    if media_col {
        g.push(
            "media-col-supported",
            kw(&["media-size", "media-top-margin", "media-bottom-margin"]),
        );
    }
    g.push(
        "pwg-raster-document-resolution-supported",
        vec![res(150), res(300)],
    );
    g.push("pwg-raster-document-type-supported", kw(&["black_1"]));
    g.push("print-color-mode-supported", kw(&["monochrome"]));
    g.push("sides-supported", kw(&["one-sided", "two-sided-long-edge"]));
    m
}

fn job_reply(status: u16, id: i32, state: i32, reasons: &[&str]) -> Message {
    let mut m = reply(status);
    let g = m.group_mut(group::JOB);
    g.push("job-id", vec![IppValue::Integer(id)]);
    g.push("job-state", vec![IppValue::Enum(state)]);
    g.push("job-state-reasons", kw(reasons));
    m
}

fn a6() -> JobMedia {
    JobMedia {
        name: "iso_a6_105x148mm".into(),
        width: 10500,
        height: 14800,
        margins: Margins {
            top: 500,
            bottom: 500,
            left: 300,
            right: 300,
        },
    }
}

fn page(dpi: u32) -> Bitmap {
    let (w, h) = a6().size_dots(dpi);
    let mut b = Bitmap::new(w, h);
    for l in 60..h - 60 {
        for p in 40..w - 40 {
            if (l / 9 + p / 13) % 4 == 0 {
                b.set(l, p, true);
            }
        }
    }
    b
}

fn count_ops(before: &[Seen], code: u16) -> usize {
    before.iter().filter(|s| s.msg.code == code).count()
}

fn names(g: &Group) -> Vec<&str> {
    g.attributes.iter().map(|a| a.name.as_str()).collect()
}

/// Appends an encoded attribute for byte comparisons (RFC 8010 section
/// 3.1.4).
fn attr_bytes(out: &mut Vec<u8>, tag: u8, name: &str, value: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&(name.len() as u16).to_be_bytes());
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value);
}

/// Decodes the compressed lines of one PWG raster page.
fn pwg_lines(data: &[u8], bpl: usize, height: usize) -> Vec<Vec<u8>> {
    let mut lines = Vec::new();
    let mut i = 0;
    while lines.len() < height {
        let repeat = usize::from(data[i]) + 1;
        i += 1;
        let mut line = Vec::new();
        while line.len() < bpl {
            let c = usize::from(data[i]);
            i += 1;
            if c <= 127 {
                line.extend(std::iter::repeat_n(data[i], c + 1));
                i += 1;
            } else {
                line.extend_from_slice(&data[i..i + 257 - c]);
                i += 257 - c;
            }
        }
        lines.extend(std::iter::repeat_n(line, repeat));
    }
    assert_eq!(i, data.len());
    lines
}

#[test]
fn prints_pwg_raster_and_waits_for_completion() {
    let r = Responder::start(|m, before| match m.code {
        op::GET_PRINTER_ATTRIBUTES => printer_reply(&["application/pdf", "image/pwg-raster"], true),
        // Margins are refused; the size alone is accepted.
        op::VALIDATE_JOB => {
            let col = m.group(group::JOB).unwrap().first("media-col").unwrap();
            if col.member("media-top-margin").is_some() {
                let mut resp = reply(0x040B);
                resp.group_mut(group::UNSUPPORTED)
                    .push("media-col", vec![col.clone()]);
                resp
            } else {
                reply(0)
            }
        }
        op::PRINT_JOB => job_reply(0, 42, 3, &["none"]),
        op::GET_JOB_ATTRIBUTES if count_ops(before, op::GET_JOB_ATTRIBUTES) == 0 => {
            job_reply(0, 42, 5, &["job-printing"])
        }
        op::GET_JOB_ATTRIBUTES => job_reply(0, 42, 9, &["job-completed-successfully"]),
        _ => reply(0x0501),
    });
    let pages = [
        page(150),
        Bitmap::new(page(150).width(), page(150).length()),
    ];
    let outcome = r.printer().print(&pages, 150, &a6(), "labels").unwrap();
    assert_eq!(outcome.job_id, 42);
    assert_eq!(outcome.state, JobState::Completed);
    assert!(outcome.is_completed());
    assert_eq!(outcome.reasons, ["job-completed-successfully"]);
    assert_eq!(
        outcome.format,
        DocumentFormat::PwgRaster(RasterType::Black1)
    );

    assert_eq!(
        r.ops(),
        [
            op::GET_PRINTER_ATTRIBUTES,
            op::VALIDATE_JOB,
            op::VALIDATE_JOB,
            op::PRINT_JOB,
            op::GET_JOB_ATTRIBUTES,
            op::GET_JOB_ATTRIBUTES
        ]
    );
    let seen = r.seen();
    assert!(seen.iter().all(|s| s.path == "/ipp/print"));
    let print = &seen[3];

    // Request bytes: IPP/1.1, Print-Job, then the operation attributes in
    // the order of RFC 8011 section 4.1.4.
    let printer_uri = format!("ipp://127.0.0.1:{}/ipp/print", r.port);
    let mut want = vec![1, 1, 0, 2];
    want.extend_from_slice(&print.msg.request_id.to_be_bytes());
    want.push(0x01);
    attr_bytes(&mut want, 0x47, "attributes-charset", b"utf-8");
    attr_bytes(&mut want, 0x48, "attributes-natural-language", b"en");
    attr_bytes(&mut want, 0x45, "printer-uri", printer_uri.as_bytes());
    assert_eq!(&print.ipp[..want.len()], want.as_slice());
    assert_ne!(print.msg.request_id, 0);

    let ops = print.msg.group(group::OPERATION).unwrap();
    assert_eq!(
        names(ops),
        [
            "attributes-charset",
            "attributes-natural-language",
            "printer-uri",
            "requesting-user-name",
            "job-name",
            "document-format"
        ]
    );
    assert_eq!(ops.text("job-name"), Some("labels"));
    assert_eq!(ops.text("document-format"), Some("image/pwg-raster"));
    let job = print.msg.group(group::JOB).unwrap();
    assert_eq!(
        names(job),
        ["copies", "media-col", "sides", "print-color-mode"]
    );
    assert_eq!(job.first("copies"), Some(&IppValue::Integer(1)));
    assert_eq!(
        job.first("media-col").unwrap().to_string(),
        "{media-size={x-dimension=10500 y-dimension=14800}}"
    );
    assert_eq!(job.text("sides"), Some("one-sided"));
    assert_eq!(job.text("print-color-mode"), Some("monochrome"));
    // The first Validate-Job carried the margins.
    assert_eq!(
        seen[1]
            .msg
            .group(group::JOB)
            .unwrap()
            .first("media-col")
            .unwrap()
            .to_string(),
        "{media-size={x-dimension=10500 y-dimension=14800} media-top-margin=500 \
         media-bottom-margin=500 media-left-margin=300 media-right-margin=300}"
    );

    // Document: two PWG raster pages that decode to the bitmaps.
    let doc = &print.doc;
    assert_eq!(&doc[..4], b"RaS2");
    let (w, h) = a6().size_dots(150);
    let bpl = w.div_ceil(8);
    let mut at = 4;
    for p in &pages {
        let hd = &doc[at..at + 1796];
        let u = |o: usize| u32::from_be_bytes(hd[o..o + 4].try_into().unwrap()) as usize;
        assert_eq!(
            (u(276), u(372), u(376), u(392), u(452)),
            (150, w, h, bpl, 2)
        );
        at += 1796;
        // Find the page end by decoding; the next page starts there.
        let mut end = at;
        let mut lines = 0;
        while lines < h {
            lines += usize::from(doc[end]) + 1;
            end += 1;
            let mut got = 0;
            while got < bpl {
                let c = usize::from(doc[end]);
                end += 1;
                if c <= 127 {
                    got += c + 1;
                    end += 1;
                } else {
                    got += 257 - c;
                    end += 257 - c;
                }
            }
        }
        let decoded = pwg_lines(&doc[at..end], bpl, h);
        for (i, l) in decoded.iter().enumerate() {
            assert_eq!(l.as_slice(), p.line(i), "line {i}");
        }
        at = end;
    }
    assert_eq!(at, doc.len());

    // Polls name the job.
    let poll = seen[4].msg.group(group::OPERATION).unwrap();
    assert_eq!(poll.first("job-id"), Some(&IppValue::Integer(42)));
    assert_eq!(
        poll.strings("requested-attributes"),
        ["job-state", "job-state-reasons", "job-state-message"]
    );
}

#[test]
fn sends_pdf_with_media_keyword_to_printer_without_raster() {
    let r = Responder::start(|m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => printer_reply(&["application/pdf"], false),
        // No Validate-Job: the first ticket goes out.
        op::VALIDATE_JOB => reply(0x0501),
        op::PRINT_JOB => job_reply(0, 7, 9, &["job-completed-successfully"]),
        _ => reply(0x0501),
    });
    let outcome = r.printer().print(&[page(72)], 72, &a6(), "pdf").unwrap();
    assert_eq!(outcome.format, DocumentFormat::Pdf);
    assert_eq!(outcome.state, JobState::Completed);
    assert_eq!(
        r.ops(),
        [op::GET_PRINTER_ATTRIBUTES, op::VALIDATE_JOB, op::PRINT_JOB]
    );
    let print = &r.seen()[2];
    let job = print.msg.group(group::JOB).unwrap();
    assert_eq!(job.text("media"), Some("iso_a6_105x148mm"));
    assert!(job.get("media-col").is_none());
    assert_eq!(
        print
            .msg
            .group(group::OPERATION)
            .unwrap()
            .text("document-format"),
        Some("application/pdf")
    );
    assert!(print.doc.starts_with(b"%PDF-1.4\n"));
    assert!(print.doc.ends_with(b"%%EOF\n"));
}

#[test]
fn reports_job_still_stopped_at_deadline() {
    let r = Responder::start(|m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => printer_reply(&["image/pwg-raster"], true),
        op::VALIDATE_JOB => reply(0),
        op::PRINT_JOB => job_reply(0, 3, 3, &["none"]),
        op::GET_JOB_ATTRIBUTES => {
            let mut m = job_reply(0, 3, 6, &["media-empty-report"]);
            m.group_mut(group::JOB).push(
                "job-state-message",
                vec![IppValue::Text("Load paper".into())],
            );
            m
        }
        _ => reply(0x0501),
    });
    let mut p = r.printer();
    p.timeouts.job_wait = Duration::from_millis(100);
    let outcome = p.print(&[page(300)], 300, &a6(), "stuck").unwrap();
    assert_eq!(outcome.state, JobState::ProcessingStopped);
    assert!(!outcome.state.is_terminal());
    assert_eq!(outcome.reasons, ["media-empty-report"]);
    assert_eq!(outcome.message.as_deref(), Some("Load paper"));
}

#[test]
fn reports_refused_job_and_unsupported_resolution() {
    let r = Responder::start(|m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => printer_reply(&["image/pwg-raster"], true),
        op::VALIDATE_JOB => reply(0),
        op::PRINT_JOB => {
            let mut m = reply(0x0506);
            m.group_mut(group::OPERATION).push(
                "status-message",
                vec![IppValue::Text("Printer paused".into())],
            );
            m
        }
        _ => reply(0x0501),
    });
    let e = r
        .printer()
        .print(&[page(150)], 150, &a6(), "x")
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "[ipp error]: Cannot complete Print-Job: server-error-not-accepting-jobs (Printer paused)"
    );
    let before = r.ops().len();
    let e = r
        .printer()
        .print(&[page(200)], 200, &a6(), "x")
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "[job error]: Unsupported resolution 200 dpi for image/pwg-raster, printer supports 150, 300 dpi"
    );
    // Only Get-Printer-Attributes went out for the second job.
    assert_eq!(r.ops()[before..], [op::GET_PRINTER_ATTRIBUTES]);
}

#[test]
fn reports_unsupported_formats() {
    let r = Responder::start(|m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => printer_reply(&["application/postscript"], true),
        _ => reply(0x0501),
    });
    let e = r
        .printer()
        .print(&[page(150)], 150, &a6(), "x")
        .unwrap_err();
    assert!(matches!(e, Error::UnsupportedFormat { .. }));
    assert_eq!(
        e.to_string(),
        "[printer error]: Unsupported document formats, printer accepts: application/postscript"
    );
    let caps = r.printer().capabilities().unwrap();
    assert_eq!(caps.make_and_model.as_deref(), Some("Test Page Printer"));
}

#[test]
fn lists_cups_queues() {
    // Names no lpoptions file or LPDEST names, so the server default wins.
    let a = "stripsmith-test-a";
    let b = "stripsmith-test-b";
    let r = Responder::start(move |m, _| match m.code {
        op::CUPS_GET_PRINTERS => {
            let mut resp = reply(0);
            for (name, state) in [(a, 3), (b, 4)] {
                resp.groups.push(Group::new(group::PRINTER));
                let g = resp.groups.last_mut().unwrap();
                g.push("printer-name", vec![IppValue::Name(name.into())]);
                g.push(
                    "printer-uri-supported",
                    vec![IppValue::Uri(format!(
                        "ipp://host.example:631/printers/{name}"
                    ))],
                );
                g.push("printer-state", vec![IppValue::Enum(state)]);
                g.push(
                    "printer-make-and-model",
                    vec![IppValue::Text("Generic PDF".into())],
                );
                g.push("printer-location", vec![IppValue::Text("Room 1".into())]);
            }
            resp
        }
        op::CUPS_GET_DEFAULT => {
            let mut resp = reply(0);
            resp.group_mut(group::PRINTER)
                .push("printer-name", vec![IppValue::Name(b.into())]);
            resp
        }
        _ => reply(0x0501),
    });
    let server = Endpoint::new("127.0.0.1", r.port, "/");
    let queues = cups::queues_at(&server, Duration::from_secs(5)).unwrap();
    assert_eq!(queues.len(), 2);
    assert_eq!(queues[0].name, a);
    assert_eq!(
        queues[0].uri.to_string(),
        format!("ipp://127.0.0.1:{}/printers/{a}", r.port)
    );
    assert_eq!(queues[1].location.as_deref(), Some("Room 1"));
    assert_eq!(queues[1].make_and_model.as_deref(), Some("Generic PDF"));
    assert!(!queues[0].is_default);
    assert!(queues[1].is_default);
    let seen = r.seen();
    assert!(seen.iter().all(|s| s.path == "/"));
    assert_eq!(seen[0].msg.code, op::CUPS_GET_PRINTERS);
    // CUPS operations carry no printer-uri.
    assert!(
        seen[0]
            .msg
            .group(group::OPERATION)
            .unwrap()
            .get("printer-uri")
            .is_none()
    );
}

#[test]
#[ignore = "reads the queues of the local CUPS server"]
fn lists_local_cups_queues() {
    // Read-only: CUPS-Get-Printers and CUPS-Get-Default, no job.
    let queues = stripsmith_printer::cups_queues().unwrap();
    eprintln!("{} queues", queues.len());
    assert!(queues.iter().filter(|q| q.is_default).count() <= 1);
}

/// Returns a printer that takes PDF and lists `modes` in
/// `print-scaling-supported`.
fn scaling_reply(modes: &[&str]) -> Message {
    let mut m = printer_reply(&["application/pdf"], true);
    m.group_mut(group::PRINTER)
        .push("print-scaling-supported", kw(modes));
    m
}

/// Returns `resp` with `names` in the unsupported attributes group.
fn unsupported(mut resp: Message, names: &[&str]) -> Message {
    let g = resp.group_mut(group::UNSUPPORTED);
    for name in names {
        g.push(name, kw(&["none"]));
    }
    resp
}

/// Returns the media request and the `print-scaling` value of a ticket.
fn ticket(s: &Seen) -> (&'static str, Option<&str>) {
    let job = s.msg.group(group::JOB).unwrap();
    let media = match job.first("media-col") {
        Some(col) if col.member("media-top-margin").is_some() => "margins",
        Some(_) => "size",
        None => "keyword",
    };
    (media, job.text("print-scaling"))
}

/// Prints one page on `r`. Returns the scaling of the outcome and the
/// Validate-Job and Print-Job tickets sent.
fn tickets(r: &Responder) -> (PageScaling, Vec<(&'static str, Option<String>)>) {
    let outcome = r.printer().print(&[page(72)], 72, &a6(), "scale").unwrap();
    assert!(outcome.is_completed());
    let sent = r
        .seen()
        .iter()
        .filter(|s| matches!(s.msg.code, op::VALIDATE_JOB | op::PRINT_JOB))
        .map(|s| {
            let (media, scaling) = ticket(s);
            (media, scaling.map(str::to_owned))
        })
        .collect();
    (outcome.scaling, sent)
}

fn off(media: &'static str) -> (&'static str, Option<String>) {
    (media, Some("none".to_owned()))
}

#[test]
fn asks_for_no_scaling() {
    let r = Responder::start(|m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => scaling_reply(&["auto", "none"]),
        op::VALIDATE_JOB => reply(0),
        op::PRINT_JOB => job_reply(0, 1, 9, &[]),
        _ => reply(0x0501),
    });
    assert_eq!(
        tickets(&r),
        (PageScaling::Off, vec![off("margins"), off("margins")])
    );
    // Print-Job sends the keyword itself.
    let print = &r.seen()[2];
    let job = print.msg.group(group::JOB).unwrap();
    assert_eq!(
        job.first("print-scaling"),
        Some(&IppValue::Keyword("none".into()))
    );
}

#[test]
fn prints_without_scaling_control() {
    for modes in [&[][..], &["auto", "fit"][..]] {
        let modes: Vec<String> = modes.iter().map(|m| (*m).to_owned()).collect();
        let r = Responder::start(move |m, _| match m.code {
            op::GET_PRINTER_ATTRIBUTES if modes.is_empty() => {
                printer_reply(&["application/pdf"], true)
            }
            op::GET_PRINTER_ATTRIBUTES => {
                scaling_reply(&modes.iter().map(String::as_str).collect::<Vec<_>>())
            }
            op::VALIDATE_JOB => reply(0),
            op::PRINT_JOB => job_reply(0, 1, 9, &[]),
            _ => reply(0x0501),
        });
        assert_eq!(
            tickets(&r),
            (
                PageScaling::PrinterDefault,
                vec![("margins", None), ("margins", None)]
            )
        );
    }
}

/// A successful answer may say that the printer ignores the attribute:
/// from Validate-Job, or first from Print-Job.
#[test]
fn reports_ignored_scaling() {
    let r = Responder::start(|m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => scaling_reply(&["none"]),
        op::VALIDATE_JOB => unsupported(reply(1), &["print-scaling"]),
        op::PRINT_JOB => job_reply(0, 1, 9, &[]),
        _ => reply(0x0501),
    });
    assert_eq!(
        tickets(&r),
        (
            PageScaling::PrinterDefault,
            vec![off("margins"), ("margins", None)]
        )
    );

    let r = Responder::start(|m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => scaling_reply(&["none"]),
        op::PRINT_JOB => unsupported(job_reply(1, 1, 9, &[]), &["print-scaling"]),
        _ => reply(0x0501),
    });
    assert_eq!(
        tickets(&r),
        (
            PageScaling::PrinterDefault,
            vec![off("margins"), off("margins")]
        )
    );
}

/// The media fallbacks keep `print-scaling`.
#[test]
fn keeps_scaling_through_media_fallbacks() {
    let r = Responder::start(|m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => scaling_reply(&["none"]),
        op::VALIDATE_JOB if m.group(group::JOB).unwrap().get("media").is_some() => reply(0),
        op::VALIDATE_JOB => unsupported(reply(0x040B), &["media-col"]),
        op::PRINT_JOB => job_reply(0, 1, 9, &[]),
        _ => reply(0x0501),
    });
    assert_eq!(
        tickets(&r),
        (
            PageScaling::Off,
            vec![off("margins"), off("size"), off("keyword"), off("keyword")]
        )
    );
}

/// A printer that rejects `print-scaling` gets the same media without it.
#[test]
fn drops_rejected_scaling_only() {
    let scaled = |m: &Message| m.group(group::JOB).unwrap().get("print-scaling").is_some();
    // Validate-Job names it.
    let r = Responder::start(move |m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => scaling_reply(&["none"]),
        op::VALIDATE_JOB if scaled(m) => unsupported(reply(0x040B), &["print-scaling"]),
        op::VALIDATE_JOB => reply(0),
        op::PRINT_JOB => job_reply(0, 1, 9, &[]),
        _ => reply(0x0501),
    });
    let dropped = PageScaling::PrinterDefault;
    assert_eq!(
        tickets(&r),
        (
            dropped,
            vec![off("margins"), ("margins", None), ("margins", None)]
        )
    );
    // Validate-Job rejects it without naming it.
    let r = Responder::start(move |m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => scaling_reply(&["none"]),
        op::VALIDATE_JOB if scaled(m) => reply(0x040B),
        op::VALIDATE_JOB => reply(0),
        op::PRINT_JOB => job_reply(0, 1, 9, &[]),
        _ => reply(0x0501),
    });
    assert_eq!(
        tickets(&r),
        (
            dropped,
            vec![
                off("margins"),
                off("size"),
                off("keyword"),
                ("margins", None),
                ("margins", None)
            ]
        )
    );
    // No Validate-Job: Print-Job names it.
    let r = Responder::start(move |m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => scaling_reply(&["none"]),
        op::PRINT_JOB if scaled(m) => unsupported(reply(0x040B), &["print-scaling"]),
        op::PRINT_JOB => job_reply(0, 1, 9, &[]),
        _ => reply(0x0501),
    });
    assert_eq!(
        tickets(&r),
        (
            dropped,
            vec![off("margins"), off("margins"), ("margins", None)]
        )
    );
}
