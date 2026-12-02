//! Decoder of the 32-byte status reply (manual pp. 24–30).

use std::fmt;

use super::Error;

/// Size of a status reply (p. 23, "The size is fixed at 32 bytes").
pub const STATUS_LEN: usize = 32;

/// Fixed header bytes 0–3: print head mark, size, Brother code, series code
/// (p. 24).
pub const STATUS_HEADER: [u8; 4] = [0x80, 0x20, b'B', b'0'];

/// Declares a one-byte code enum with an `Unknown` fallback and manual names.
macro_rules! code_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $code:literal => $text:literal,)* }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name {
            $($variant,)*
            Unknown(u8),
        }

        impl $name {
            pub fn from_code(code: u8) -> Self {
                match code {
                    $($code => Self::$variant,)*
                    other => Self::Unknown(other),
                }
            }

            pub fn code(self) -> u8 {
                match self {
                    $(Self::$variant => $code,)*
                    Self::Unknown(c) => c,
                }
            }

            /// Returns the name used in the manual.
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)*
                    Self::Unknown(_) => "Unknown",
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{} ({:02X}h)", self.name(), self.code())
            }
        }
    };
}

code_enum! {
    /// Model code, status byte 4 (p. 24).
    Model {
        PtE550w = 0x66 => "PT-E550W",
        PtP750w = 0x68 => "PT-P750W",
    }
}

code_enum! {
    /// Media type, status byte 11 (p. 27); also `ESC i z` n2 (p. 32).
    MediaType {
        NoMedia = 0x00 => "No media",
        LaminatedTape = 0x01 => "Laminated tape",
        NonLaminatedTape = 0x03 => "Non-laminated tape",
        HeatShrink2to1 = 0x11 => "Heat-Shrink Tube (HS 2:1)",
        HeatShrink3to1 = 0x17 => "Heat-Shrink Tube (HS 3:1)",
        Incompatible = 0xFF => "Incompatible tape",
    }
}

code_enum! {
    /// Status type, status byte 18 (p. 28).
    StatusType {
        ReplyToRequest = 0x00 => "Reply to status request",
        PrintingCompleted = 0x01 => "Printing completed",
        ErrorOccurred = 0x02 => "Error occurred",
        ExitIfMode = 0x03 => "Exit IF mode (not used)",
        TurnedOff = 0x04 => "Turned off",
        Notification = 0x05 => "Notification",
        PhaseChange = 0x06 => "Phase change",
    }
}

code_enum! {
    /// Notification number, status byte 22 (p. 29).
    Notification {
        NotAvailable = 0x00 => "Not available",
        CoverOpen = 0x01 => "Cover open",
        CoverClosed = 0x02 => "Cover closed",
    }
}

code_enum! {
    /// Tape colour, status byte 24 (p. 29–30).
    TapeColour {
        White = 0x01 => "White",
        Other = 0x02 => "Other",
        Clear = 0x03 => "Clear",
        Red = 0x04 => "Red",
        Blue = 0x05 => "Blue",
        Yellow = 0x06 => "Yellow",
        Green = 0x07 => "Green",
        Black = 0x08 => "Black",
        ClearWhiteText = 0x09 => "Clear (White text)",
        MatteWhite = 0x20 => "Matte White",
        MatteClear = 0x21 => "Matte Clear",
        MatteSilver = 0x22 => "Matte Silver",
        SatinGold = 0x23 => "Satin Gold",
        SatinSilver = 0x24 => "Satin Silver",
        BlueD = 0x30 => "Blue (D)",
        RedD = 0x31 => "Red (D)",
        FluorescentOrange = 0x40 => "Fluorescent Orange",
        FluorescentYellow = 0x41 => "Fluorescent Yellow",
        BerryPinkS = 0x50 => "Berry Pink (S)",
        LightGrayS = 0x51 => "Light Gray (S)",
        LimeGreenS = 0x52 => "Lime Green (S)",
        YellowF = 0x60 => "Yellow (F)",
        PinkF = 0x61 => "Pink (F)",
        BlueF = 0x62 => "Blue (F)",
        WhiteHeatShrink = 0x70 => "White (Heat-shrink Tube)",
        WhiteFlexId = 0x90 => "White (Flex. ID)",
        YellowFlexId = 0x91 => "Yellow (Flex. ID)",
        Cleaning = 0xF0 => "Cleaning",
        Stencil = 0xF1 => "Stencil",
        Incompatible = 0xFF => "Incompatible",
    }
}

code_enum! {
    /// Text colour, status byte 25 (p. 30).
    TextColour {
        White = 0x01 => "White",
        Other = 0x02 => "Other",
        Red = 0x04 => "Red",
        Blue = 0x05 => "Blue",
        Black = 0x08 => "Black",
        Gold = 0x0A => "Gold",
        BlueF = 0x62 => "Blue (F)",
        Cleaning = 0xF0 => "Cleaning",
        Stencil = 0xF1 => "Stencil",
        Incompatible = 0xFF => "Incompatible",
    }
}

/// Error information 1, status byte 8 (p. 26). Unlisted bits are "Not used".
pub const ERROR1_BITS: [(u8, &str); 4] = [
    (0x01, "No media"),
    (0x04, "Cutter jam"),
    (0x08, "Weak batteries"),
    (0x40, "High-voltage adapter"),
];

/// Error information 2, status byte 9 (p. 26). Unlisted bits are "Not used".
pub const ERROR2_BITS: [(u8, &str); 3] = [
    (0x01, "Replace media (wrong media)"),
    (0x10, "Cover open"),
    (0x20, "Overheating"),
];

/// Phase type and phase number, status bytes 19–21 (p. 28).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Phase {
    /// 00h editing state (reception possible), 01h printing state.
    pub phase_type: u8,
    pub number: u16,
}

impl Phase {
    /// Returns the manual's name for the phase.
    pub fn name(self) -> &'static str {
        match (self.phase_type, self.number) {
            (0x00, 0) => "Editing state (reception possible)",
            (0x00, 1) => "Editing state: Feed",
            (0x01, 0) => "Printing state: Printing",
            (0x01, 10) | (0x01, 25) => "Printing state: (Not used)",
            (0x01, 20) => "Printing state: Cover open while receiving",
            _ => "Unknown",
        }
    }
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} (type {:02X}h, number {})",
            self.name(),
            self.phase_type,
            self.number
        )
    }
}

/// Decoded status reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub raw: [u8; STATUS_LEN],
    pub model: Model,
    pub country: u8,
    pub error1: u8,
    pub error2: u8,
    /// Tape width in mm; 3.5 mm tape reports 4, no tape 0 (p. 27).
    pub media_width_mm: u8,
    pub media_type: MediaType,
    pub number_of_colours: u8,
    pub fonts: u8,
    /// Byte 15: value set by "various mode settings", 00h if not set.
    pub mode: u8,
    pub density: u8,
    /// Byte 17: fixed at 00h for TZe tape.
    pub media_length: u8,
    pub status_type: StatusType,
    pub phase: Phase,
    pub notification: Notification,
    pub expansion_area: u8,
    pub tape_colour: TapeColour,
    pub text_colour: TextColour,
    /// Bytes 26–29: "default hardware information to be used for checking".
    pub hardware_settings: [u8; 4],
}

impl Status {
    /// Decodes a 32-byte status reply.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let raw: [u8; STATUS_LEN] = bytes
            .try_into()
            .map_err(|_| Error::StatusLength(bytes.len()))?;
        if raw[..4] != STATUS_HEADER {
            return Err(Error::StatusHeader(raw[0], raw[1], raw[2], raw[3]));
        }
        Ok(Self {
            raw,
            model: Model::from_code(raw[4]),
            country: raw[5],
            error1: raw[8],
            error2: raw[9],
            media_width_mm: raw[10],
            media_type: MediaType::from_code(raw[11]),
            number_of_colours: raw[12],
            fonts: raw[13],
            mode: raw[15],
            density: raw[16],
            media_length: raw[17],
            status_type: StatusType::from_code(raw[18]),
            phase: Phase {
                phase_type: raw[19],
                number: u16::from_be_bytes([raw[20], raw[21]]),
            },
            notification: Notification::from_code(raw[22]),
            expansion_area: raw[23],
            tape_colour: TapeColour::from_code(raw[24]),
            text_colour: TextColour::from_code(raw[25]),
            hardware_settings: [raw[26], raw[27], raw[28], raw[29]],
        })
    }

    /// Describes model, media, colours and errors in one line, e.g.
    /// `PT-P750W (68h), width code 9, Laminated tape (01h), Yellow (06h) tape,
    /// Black (08h) text, errors: none`.
    pub fn summary(&self) -> String {
        let errors = self.errors();
        format!(
            "{}, width code {}, {}, {} tape, {} text, errors: {}",
            self.model,
            self.media_width_mm,
            self.media_type,
            self.tape_colour,
            self.text_colour,
            if errors.is_empty() {
                "none".to_owned()
            } else {
                errors.join(", ")
            }
        )
    }

    /// Returns the names of all set error bits, including unlisted ones.
    pub fn errors(&self) -> Vec<String> {
        fn bits(byte: u8, table: &[(u8, &str)], label: &str, out: &mut Vec<String>) {
            for bit in 0..8 {
                let mask = 1u8 << bit;
                if byte & mask == 0 {
                    continue;
                }
                match table.iter().find(|(m, _)| *m == mask) {
                    Some((_, name)) => out.push((*name).to_owned()),
                    None => out.push(format!("{label} bit {bit} (not used)")),
                }
            }
        }
        let mut out = Vec::new();
        bits(self.error1, &ERROR1_BITS, "Error information 1", &mut out);
        bits(self.error2, &ERROR2_BITS, "Error information 2", &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> [u8; 32] {
        let mut b = [0u8; 32];
        b[..4].copy_from_slice(&STATUS_HEADER);
        b[4] = 0x68;
        b[5] = b'0';
        b[10] = 12;
        b[11] = 0x01;
        b[24] = 0x01;
        b[25] = 0x08;
        b
    }

    #[test]
    fn decodes_idle_reply() {
        let s = Status::decode(&sample()).unwrap();
        assert_eq!(s.model, Model::PtP750w);
        assert_eq!(s.media_width_mm, 12);
        assert_eq!(s.media_type, MediaType::LaminatedTape);
        assert_eq!(s.status_type, StatusType::ReplyToRequest);
        assert_eq!(s.phase.name(), "Editing state (reception possible)");
        assert_eq!(s.tape_colour, TapeColour::White);
        assert_eq!(s.text_colour, TextColour::Black);
        assert!(s.errors().is_empty());
    }

    #[test]
    fn decodes_errors_and_phase() {
        let mut b = sample();
        b[8] = 0x01 | 0x02;
        b[9] = 0x10;
        b[18] = 0x02;
        b[19] = 0x01;
        b[21] = 20;
        b[22] = 0x01;
        let s = Status::decode(&b).unwrap();
        assert_eq!(
            s.errors(),
            [
                "No media",
                "Error information 1 bit 1 (not used)",
                "Cover open"
            ]
        );
        assert_eq!(s.status_type, StatusType::ErrorOccurred);
        assert_eq!(s.phase.name(), "Printing state: Cover open while receiving");
        assert_eq!(s.notification, Notification::CoverOpen);
    }

    #[test]
    fn unknown_codes_survive() {
        let mut b = sample();
        b[24] = 0x77;
        let s = Status::decode(&b).unwrap();
        assert_eq!(s.tape_colour, TapeColour::Unknown(0x77));
        assert_eq!(s.tape_colour.to_string(), "Unknown (77h)");
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(Status::decode(&[0; 31]), Err(Error::StatusLength(31)));
        let mut b = sample();
        b[0] = 0x81;
        assert_eq!(
            Status::decode(&b),
            Err(Error::StatusHeader(0x81, 0x20, 0x42, 0x30))
        );
    }
}
