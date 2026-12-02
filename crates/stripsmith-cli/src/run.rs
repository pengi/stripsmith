//! Subcommand implementations.

use std::path::Path;

use serde_json::Value;
use stripsmith_bundle::Bundle;
use stripsmith_model::{
    Color, LabelLength, MediaKind, Severity, TapeSpec, Template, command_schema, template_schema,
    validate,
};
use stripsmith_render::{PreviewOptions, encode_png};

use crate::cli::{Cli, Cmd, NewArgs, PreviewArgs, SchemaKind, ValidateArgs};
use crate::data::{parse_sets, read_rows, select_rows};
use crate::error::CliError;
use crate::load::{load_template, profile_for, read_font_dirs, renderer};
use crate::printing::{self, Ctx};

/// Runs the command. Returns `Ok(false)` when validation found errors.
pub fn run(cli: Cli) -> Result<bool, CliError> {
    let ctx = Ctx {
        printer: cli.printer.as_deref(),
        no_system_fonts: cli.no_system_fonts,
        font_dirs: &cli.font_dir,
    };
    match cli.command {
        Cmd::Preview(a) => preview(&a, cli.no_system_fonts, &cli.font_dir).map(|()| true),
        Cmd::Validate(a) => validate_cmd(&a, cli.no_system_fonts, &cli.font_dir),
        Cmd::Schema { kind } => {
            let schema = match kind {
                SchemaKind::Template => template_schema(),
                SchemaKind::Command => command_schema(),
            };
            let text = serde_json::to_string_pretty(&schema)
                .map_err(|e| CliError::Data(format!("Cannot serialize schema: {e}")))?;
            println!("{text}");
            Ok(true)
        }
        Cmd::Fonts { search } => {
            fonts(search.as_deref(), cli.no_system_fonts, &cli.font_dir).map(|()| true)
        }
        Cmd::New(a) => new(&a).map(|()| true),
        Cmd::Printers(c) => printing::printers(c).map(|()| true),
        Cmd::Status => printing::status(&ctx).map(|()| true),
        Cmd::Tape(c) => printing::tape(&ctx, c).map(|()| true),
        Cmd::Start => printing::start(&ctx).map(|()| true),
        Cmd::Print(a) => printing::print(&ctx, &a, false),
        Cmd::Finish { defer } => printing::finish(&ctx, defer).map(|()| true),
        Cmd::Auto(a) => printing::print(&ctx, &a, true),
    }
}

fn preview(
    args: &PreviewArgs,
    no_system_fonts: bool,
    font_dirs: &[std::path::PathBuf],
) -> Result<(), CliError> {
    if args.scale == 0 {
        return Err(CliError::usage("Invalid --scale 0, expected at least 1"));
    }
    let sets = parse_sets(&args.set)?;
    let rows = args.input.data.as_deref().map(read_rows).transpose()?;
    let rows = select_rows(rows, args.row, &sets)?;
    let output = match (&args.output, rows.len()) {
        (Some(o), _) => o.clone(),
        (None, 1) => "preview.png".to_owned(),
        (None, _) => "preview-{n}.png".to_owned(),
    };
    if rows.len() > 1 && !output.contains("{n}") {
        return Err(CliError::usage(format!(
            "Missing `{{n}}` in output path for {} rows",
            rows.len()
        )));
    }
    let loaded = load_template(&args.input.template, font_dirs)?;
    let profile = profile_for(&loaded.template, args.input.device.as_deref())?;
    let mut renderer = renderer(no_system_fonts);
    let opts = PreviewOptions {
        scale: args.scale as f32,
        show_printable_area: args.overlays,
        show_margins: args.overlays,
    };
    for (n, row) in &rows {
        let label = renderer.render(&loaded.template, row, &profile, &loaded.resources)?;
        for issue in &label.issues {
            eprintln!("{}", with_row(issue, *n, rows.len()));
        }
        let png = encode_png(&label.preview(&opts))?;
        let path = output.replace("{n}", &n.to_string());
        std::fs::write(&path, png).map_err(|e| CliError::io(Path::new(&path), e))?;
    }
    Ok(())
}

fn with_row(issue: &impl std::fmt::Display, n: usize, total: usize) -> String {
    if total > 1 {
        format!("{issue} (row {n})")
    } else {
        issue.to_string()
    }
}

fn parse_enum<T: serde::de::DeserializeOwned>(flag: &str, value: &str) -> Result<T, CliError> {
    serde_json::from_value(Value::String(value.to_owned()))
        .map_err(|_| CliError::usage(format!("Invalid --{flag} `{value}`")))
}

fn validate_cmd(
    args: &ValidateArgs,
    no_system_fonts: bool,
    font_dirs: &[std::path::PathBuf],
) -> Result<bool, CliError> {
    let rows = args.input.data.as_deref().map(read_rows).transpose()?;
    let rows = select_rows(rows, None, &[])?;
    let loaded = load_template(&args.input.template, font_dirs)?;
    let profile = profile_for(&loaded.template, args.input.device.as_deref())?;
    let tape = args
        .tape_width
        .map(|width_mm| -> Result<TapeSpec, CliError> {
            Ok(TapeSpec {
                width_mm,
                media: args
                    .media
                    .as_deref()
                    .map(|v| parse_enum::<MediaKind>("media", v))
                    .transpose()?
                    .unwrap_or_default(),
                tape_color: args
                    .tape_color
                    .as_deref()
                    .map(|v| parse_enum::<Color>("tape-color", v))
                    .transpose()?
                    .unwrap_or(Color::White),
                text_color: args
                    .text_color
                    .as_deref()
                    .map(|v| parse_enum::<Color>("text-color", v))
                    .transpose()?
                    .unwrap_or(Color::Black),
            })
        })
        .transpose()?;
    let mut ok = true;
    for issue in validate(&loaded.template, &profile, tape.as_ref()) {
        ok &= issue.severity != Severity::Error;
        eprintln!("{issue}");
    }
    for path in &loaded.missing_assets {
        ok = false;
        eprintln!("[bundle error]: Missing asset `{path}`");
    }
    let mut renderer = renderer(no_system_fonts);
    for (n, row) in &rows {
        let label = renderer.render(&loaded.template, row, &profile, &loaded.resources);
        match label {
            Ok(label) => {
                for issue in &label.issues {
                    ok &= issue.severity != Severity::Error;
                    eprintln!("{}", with_row(issue, *n, rows.len()));
                }
            }
            Err(e) => {
                ok = false;
                eprintln!("{e} (row {n})");
            }
        }
    }
    Ok(ok)
}

fn fonts(
    search: Option<&str>,
    no_system_fonts: bool,
    font_dirs: &[std::path::PathBuf],
) -> Result<(), CliError> {
    let resources = stripsmith_render::MemoryResources {
        fonts: read_font_dirs(font_dirs)?,
        ..Default::default()
    };
    let mut renderer = renderer(no_system_fonts);
    renderer.load_fonts(&resources);
    let needle = search.map(str::to_lowercase);
    for fam in renderer.font_families() {
        if needle
            .as_deref()
            .is_some_and(|n| !fam.family.to_lowercase().contains(n))
        {
            continue;
        }
        println!("{}", fam.family);
        for face in &fam.faces {
            let source = match &face.source {
                stripsmith_render::FontSource::System { path } => path.clone(),
                stripsmith_render::FontSource::Embedded { file_name } => {
                    format!("embedded:{file_name}")
                }
            };
            println!(
                "  {} {} {} embedding={} {}",
                face.weight,
                if face.italic { "italic" } else { "normal" },
                face.post_script_name,
                embedding_name(face.embedding),
                source
            );
        }
    }
    Ok(())
}

fn embedding_name(e: stripsmith_render::Embedding) -> &'static str {
    use stripsmith_render::Embedding::*;
    match e {
        Installable => "installable",
        Editable => "editable",
        PreviewPrint => "preview-print",
        Restricted => "restricted",
    }
}

fn new(args: &NewArgs) -> Result<(), CliError> {
    let name = args.name.clone().unwrap_or_else(|| {
        args.path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Label".to_owned())
    });
    let mut template = Template::new(
        name,
        TapeSpec::laminated(args.tape_width, Color::White, Color::Black),
    );
    // The default 4 mm length is below the device minimum.
    template.length = LabelLength::Auto { min_mm: 20.0 };
    let bundle = Bundle::new(template);
    if args
        .path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("strip"))
    {
        bundle.save(&args.path)?;
    } else {
        bundle.save_dir(&args.path)?;
    }
    Ok(())
}
