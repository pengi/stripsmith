//! Subcommand implementations.

use std::path::Path;

use serde_json::Value;
use stripsmith_app::{
    AppError, DesignTarget, DrawnPreview, Issue, LabelScene, ModeRequest, PreviewRequest,
    PreviewScale, PreviewSheets, Row, SHEET_ALLOCATOR, check_template, default_dpi, design_target,
    draw_preview, has_errors, load_template, new_template, parse_sets, read_font_dirs, read_rows,
    renderer, row_tag, select_rows,
};
use stripsmith_bundle::Bundle;
use stripsmith_model::{
    Cassette, Color, Material, MaterialType, command_schema, resolutions, template_schema,
};
use stripsmith_render::{Rasterizer, encode_png};

use crate::cli::{Cli, Cmd, ModeArg, NewArgs, PreviewArgs, SchemaKind, ValidateArgs};
use crate::printing::{self, Ctx};

/// Runs the command. Returns `Ok(false)` when validation found errors.
pub fn run(cli: Cli) -> Result<bool, AppError> {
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
                .map_err(|e| AppError::Data(format!("Cannot serialize schema: {e}")))?;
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
        Cmd::Tapes(c) => printing::tapes(c).map(|()| true),
        Cmd::Start => printing::start(&ctx).map(|()| true),
        Cmd::Print(a) => printing::print(&ctx, &a.print, false, a.finish),
        Cmd::Finish { defer } => printing::finish(&ctx, defer).map(|()| true),
        Cmd::Auto(a) => printing::print(&ctx, &a, true, false),
        Cmd::ReferenceSheet(a) => printing::reference_sheet(&ctx, &a).map(|()| true),
    }
}

fn preview(
    args: &PreviewArgs,
    no_system_fonts: bool,
    font_dirs: &[std::path::PathBuf],
) -> Result<(), AppError> {
    for (flag, value) in [("scale", args.scale), ("pixels-per-mm", args.pixels_per_mm)] {
        if let Some(v) = value
            && !(v.is_finite() && v > 0.0)
        {
            return Err(AppError::usage(format!(
                "Invalid --{flag} {v}, expected above 0"
            )));
        }
    }
    let sets = parse_sets(&args.set)?;
    let rows = args.input.data.as_deref().map(read_rows).transpose()?;
    let rows = select_rows(rows, args.row, &sets)?;
    let loaded = load_template(&args.input.template, font_dirs)?;
    let media = &loaded.template.media;
    let sheets = (!args.labels && media.as_label_sheet().is_some())
        .then(|| PreviewSheets::new(media, rows.len(), &SHEET_ALLOCATOR))
        .transpose()?;
    let (count, noun) = match &sheets {
        Some(s) => (s.sheets().len(), "sheets"),
        None => (rows.len(), "rows"),
    };
    let output = match (&args.output, count) {
        (Some(o), _) => o.clone(),
        (None, 1) => "preview.png".to_owned(),
        (None, _) => "preview-{n}.png".to_owned(),
    };
    if count > 1 && !output.contains("{n}") {
        return Err(AppError::usage(format!(
            "Missing `{{n}}` in output path for {count} {noun}"
        )));
    }
    let target = design_target(&loaded.template, args.input.device.as_deref())?;
    let mut renderer = renderer(no_system_fonts);
    let request = PreviewRequest {
        scale: match (args.scale, args.pixels_per_mm) {
            (Some(v), _) => PreviewScale::PerDot(v),
            (None, Some(v)) => PreviewScale::PerMm(v),
            (None, None) => PreviewScale::Default,
        },
        mode: match args.mode {
            ModeArg::Auto => ModeRequest::Auto,
            ModeArg::Dots => ModeRequest::Dots,
            ModeArg::Smooth => ModeRequest::Smooth,
        },
        overlays: args.overlays,
    };
    let mut rasterizer = Rasterizer::new();
    let mut render = |(n, row): &(usize, Row)| -> Result<LabelScene, AppError> {
        let label = renderer.scene(
            &loaded.template,
            row,
            target.render_target(),
            &loaded.resources,
        )?;
        for issue in &label.issues {
            eprintln!(
                "{}",
                Issue::from_render(issue.clone(), row_tag(*n, rows.len()))
            );
        }
        Ok(label)
    };
    let write = |n: usize, drawn: DrawnPreview| {
        let png = encode_png(&drawn.image)?;
        let path = output.replace("{n}", &n.to_string());
        std::fs::write(&path, png).map_err(|e| AppError::io(Path::new(&path), e))
    };
    match &sheets {
        Some(sheets) => {
            for (i, sheet) in sheets.sheets().iter().enumerate() {
                let scene = |label: usize| Ok(render(&rows[label])?.scene);
                write(i + 1, sheets.draw(sheet, scene, request, &mut rasterizer)?)?;
            }
        }
        None => {
            for row in &rows {
                let label = render(row)?;
                write(
                    row.0,
                    draw_preview(&label, media, request, &mut rasterizer)?,
                )?;
            }
        }
    }
    Ok(())
}

fn parse_enum<T: serde::de::DeserializeOwned>(flag: &str, value: &str) -> Result<T, AppError> {
    serde_json::from_value(Value::String(value.to_owned()))
        .map_err(|_| AppError::usage(format!("Invalid --{flag} `{value}`")))
}

fn validate_cmd(
    args: &ValidateArgs,
    no_system_fonts: bool,
    font_dirs: &[std::path::PathBuf],
) -> Result<bool, AppError> {
    let rows = args.input.data.as_deref().map(read_rows).transpose()?;
    let rows = select_rows(rows, None, &[])?;
    let loaded = load_template(&args.input.template, font_dirs)?;
    let target = design_target(&loaded.template, args.input.device.as_deref())?;
    if matches!(target, DesignTarget::Page { .. }) && args.tape_width.is_some() {
        return Err(AppError::usage("Unsupported --tape-width for page media"));
    }
    let tape = args
        .tape_width
        .map(|size| -> Result<Cassette, AppError> {
            Ok(Cassette {
                size,
                material: Material {
                    r#type: args
                        .media
                        .as_deref()
                        .map(|v| parse_enum::<MaterialType>("media", v))
                        .transpose()?
                        .unwrap_or_default(),
                    color: args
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
                },
            })
        })
        .transpose()?;
    let mut renderer = renderer(no_system_fonts);
    let issues = check_template(
        &mut renderer,
        &loaded.template,
        &target,
        &loaded.resources,
        &loaded.missing_assets,
        &rows,
        tape.as_ref(),
    );
    for issue in &issues {
        eprintln!("{issue}");
    }
    Ok(!has_errors(&issues))
}

fn fonts(
    search: Option<&str>,
    no_system_fonts: bool,
    font_dirs: &[std::path::PathBuf],
) -> Result<(), AppError> {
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

fn new(args: &NewArgs) -> Result<(), AppError> {
    let name = args.name.clone().unwrap_or_else(|| {
        args.path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Label".to_owned())
    });
    let supported = resolutions();
    let dpi = args.dpi.unwrap_or_else(default_dpi);
    if !supported.contains(&dpi) {
        let expected: Vec<String> = supported.iter().map(u32::to_string).collect();
        return Err(AppError::usage(format!(
            "Unsupported --dpi {dpi}, expected {}",
            expected.join(" or ")
        )));
    }
    let template = new_template(name, args.tape_width, dpi)?;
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
