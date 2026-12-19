//! Page printer of page job tests: an in-process IPP responder with the
//! attributes a job is planned from.

#[path = "../../../stripsmith-printer/tests/support/responder.rs"]
pub mod responder;

use responder::{Responder, reply};
use stripsmith_printer::ipp::{IppValue, Message, UNIT_DPI, group, op};

pub fn keywords(values: &[&str]) -> Vec<IppValue> {
    values
        .iter()
        .map(|v| IppValue::Keyword((*v).into()))
        .collect()
}

/// Printer with A4 paper, loaded with it.
#[derive(Clone, Copy)]
pub struct Fake {
    pub format: &'static str,
    /// `print-scaling-supported`.
    pub scaling: &'static [&'static str],
    /// Answers Validate-Job.
    pub validate: fn() -> Message,
    /// `job-state` of every job.
    pub state: i32,
    /// Top, bottom, left and right margin, hundredths of a millimetre.
    pub margins: [i32; 4],
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            format: "application/pdf",
            scaling: &["auto", "none"],
            validate: || reply(0),
            state: 9,
            margins: [500; 4],
        }
    }
}

impl Fake {
    pub fn start(self) -> Responder {
        Responder::start(move |m, _| match m.code {
            op::GET_PRINTER_ATTRIBUTES => self.attributes(),
            op::VALIDATE_JOB => (self.validate)(),
            op::PRINT_JOB => {
                let mut m = reply(0);
                let g = m.group_mut(group::JOB);
                g.push("job-id", vec![IppValue::Integer(1)]);
                g.push("job-state", vec![IppValue::Enum(self.state)]);
                m
            }
            _ => reply(0x0501),
        })
    }

    fn attributes(self) -> Message {
        let mut m = reply(0);
        let g = m.group_mut(group::PRINTER);
        g.push("printer-state", vec![IppValue::Enum(3)]);
        g.push(
            "document-format-supported",
            vec![IppValue::MimeMediaType(self.format.into())],
        );
        g.push(
            "pwg-raster-document-resolution-supported",
            vec![IppValue::Resolution {
                x: 300,
                y: 300,
                unit: UNIT_DPI,
            }],
        );
        g.push("pwg-raster-document-type-supported", keywords(&["black_1"]));
        g.push("media-supported", keywords(&["iso_a4_210x297mm"]));
        g.push("media-ready", keywords(&["iso_a4_210x297mm"]));
        g.push("media-col-supported", keywords(&["media-size"]));
        for (side, margin) in ["top", "bottom", "left", "right"].iter().zip(self.margins) {
            g.push(
                &format!("media-{side}-margin-supported"),
                vec![IppValue::Integer(margin)],
            );
        }
        g.push("print-scaling-supported", keywords(self.scaling));
        m
    }
}
