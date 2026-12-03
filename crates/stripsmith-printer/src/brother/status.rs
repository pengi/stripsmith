//! Decoder of the 32-byte status reply (manual pp. 24–30).
//!
//! Byte 4 names the model; its profile from the printer tables says how to
//! read the bytes that differ between families: battery level (byte 6),
//! extended error (byte 7), the error bits and the media types the model
//! reports. Codes that the families share decode the same everywhere.

use std::fmt;

use stripsmith_model::{
    DeviceProfile, PrinterFamily, StatusByteKind, device_profile_by_status_code,
};

use super::Error;

/// Size of a status reply (p. 23, "The size is fixed at 32 bytes").
pub const STATUS_LEN: usize = 32;

/// Fixed header bytes 0–3: print head mark, size, Brother code, series code
/// (p. 24).
pub const STATUS_HEADER: [u8; 4] = [0x80, 0x20, b'B', b'0'];

/// Declares a one-byte code enum with an `Unknown` fallback and manual names.
macro_rules! code_enum {
    ($(#[$meta:meta])* $name:ident {
        $($(#[$vmeta:meta])* $variant:ident = $code:literal => $text:literal,)*
    }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name {
            $($(#[$vmeta])* $variant,)*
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

/// Model code, status byte 4 (p. 24), with the model the printer tables
/// give it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub code: u8,
    /// Model name of the printer tables (`PT-P750W`); `None` for a code no
    /// table row has.
    pub name: Option<String>,
    pub family: Option<PrinterFamily>,
}

impl Model {
    /// Looks up a model code in the printer tables.
    pub fn from_code(code: u8) -> Self {
        Self::with_profile(code, device_profile_by_status_code(code).as_ref())
    }

    fn with_profile(code: u8, profile: Option<&DeviceProfile>) -> Self {
        Self {
            code,
            name: profile.map(|p| p.model.clone()),
            family: profile.map(|p| p.family),
        }
    }

    /// Returns the profile of the model, if the printer tables have it.
    pub fn profile(&self) -> Option<DeviceProfile> {
        device_profile_by_status_code(self.code)
    }
}

impl fmt::Display for Model {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({:02X}h)",
            self.name.as_deref().unwrap_or("Unknown"),
            self.code
        )
    }
}

code_enum! {
    /// Media type, status byte 11 (p. 27); also `ESC i z` n2 (p. 32).
    MediaType {
        NoMedia = 0x00 => "No media",
        LaminatedTape = 0x01 => "Laminated tape",
        NonLaminatedTape = 0x03 => "Non-laminated tape",
        /// PT-P900 and PT-E310BT families.
        FabricTape = 0x04 => "Fabric tape",
        HeatShrink2to1 = 0x11 => "Heat-Shrink Tube (HS 2:1)",
        /// PT-P900 family except the PT-P910BT.
        FleTape = 0x13 => "FLe tape",
        /// PT-P900 and PT-E310BT families.
        FlexibleIdTape = 0x14 => "Flexible ID tape",
        /// PT-P900 and PT-E310BT families.
        SatinTape = 0x15 => "Satin tape",
        /// PT-E310BT family.
        SelfLaminatingTape = 0x16 => "Self-laminating tape",
        HeatShrink3to1 = 0x17 => "Heat-Shrink Tube (HS 3:1)",
        Incompatible = 0xFF => "Incompatible tape",
    }
}

impl MediaType {
    /// Decodes byte 11 for a model: a code its profile does not list stays
    /// `Unknown`, so a PT-P750W keeps reporting the codes its reference
    /// leaves out as unknown. Without a profile every known code decodes.
    pub fn for_model(code: u8, profile: Option<&DeviceProfile>) -> Self {
        match profile {
            Some(p) if !p.protocol.status_media_types.contains(&code) => Self::Unknown(code),
            _ => Self::from_code(code),
        }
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
    /// Notification number, status byte 22 (p. 29). The codes of the
    /// families do not overlap.
    Notification {
        NotAvailable = 0x00 => "Not available",
        CoverOpen = 0x01 => "Cover open",
        CoverClosed = 0x02 => "Cover closed",
        /// PT-P900 and PT-E310BT families.
        CoolingStarted = 0x03 => "Cooling (started)",
        /// PT-P900 and PT-E310BT families.
        CoolingFinished = 0x04 => "Cooling (finished)",
        /// PT-E310BT.
        CutWaitStarted = 0x0B => "Cut wait (started)",
        /// PT-E310BT.
        CutWaitFinished = 0x0C => "Cut wait (finished)",
    }
}

code_enum! {
    /// Extended error, status byte 7 of the PT-P900 and PT-E310BT families.
    ExtendedError {
        /// PT-P900 family except the PT-P910BT.
        FleTapeEnd = 0x10 => "FLe tape end",
        /// PT-P900 family except the PT-P910BT.
        HighResDraftPrinting = 0x1D => "High-resolution/draft printing error",
        /// PT-P900 family except the PT-P910BT.
        AdapterPullInsert = 0x1E => "Adapter pull/insert error",
        IncompatibleMedia = 0x21 => "Incompatible media error",
        /// PT-E310BT family.
        UnsupportedUsbPower = 0x27 => "Unsupported USB power source",
    }
}

/// Battery level, status byte 6 of the PT-P900 and PT-E310BT families.
///
/// The PT-P900/P900W/P950NW report 00h–04h and FFh; the PT-P910BT and the
/// PT-E310BT family report 20h–24h without and 30h–34h with the AC adapter,
/// and 37h without a battery. The ranges do not overlap. The PT-P910BT's
/// full, half and low (20h, 22h, 23h) are levels 4, 2 and 1 of the
/// PT-E310BT family's scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryLevel(pub u8);

impl BatteryLevel {
    /// Returns the level's name.
    pub fn name(self) -> &'static str {
        match self.0 {
            0x00 => "Full",
            0x01 => "Half",
            0x02 => "Low",
            0x03 | 0x24 | 0x34 => "Needs charging",
            0x04 => "AC adapter",
            0x20 | 0x30 => "Level 4 (full)",
            0x21 | 0x31 => "Level 3",
            0x22 | 0x32 => "Level 2 (half)",
            0x23 | 0x33 => "Level 1 (low)",
            0x37 => "No battery",
            0xFF => "Unknown",
            _ => "Unlisted",
        }
    }

    /// Returns whether the AC adapter is connected, where the code says.
    pub fn ac_adapter(self) -> Option<bool> {
        match self.0 {
            0x04 | 0x30..=0x34 | 0x37 => Some(true),
            0x20..=0x24 => Some(false),
            _ => None,
        }
    }
}

impl fmt::Display for BatteryLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ac = match (self.0, self.ac_adapter()) {
            (0x30..=0x34, Some(true)) => ", AC adapter",
            _ => "",
        };
        write!(f, "{}{ac} ({:02X}h)", self.name(), self.0)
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

/// Error information 1, status byte 8 (p. 26), of the PT-P750W and
/// PT-H500 families and of unknown models. Unlisted bits are "Not used".
pub const ERROR1_BITS: [(u8, &str); 4] = [
    (0x01, "No media"),
    (0x04, "Cutter jam"),
    (0x08, "Weak batteries"),
    (0x40, "High-voltage adapter"),
];

/// Error information 2, status byte 9 (p. 26), of the PT-P750W and
/// PT-H500 families and of unknown models. Unlisted bits are "Not used".
pub const ERROR2_BITS: [(u8, &str); 3] = [
    (0x01, "Replace media (wrong media)"),
    (0x10, "Cover open"),
    (0x20, "Overheating"),
];

/// Error information 1 of the PT-P900 family. The reference marks bit 4
/// ("printer in use") unsupported on every model.
pub const ERROR1_BITS_P900: [(u8, &str); 5] = [
    (0x01, "No media"),
    (0x02, "End of media"),
    (0x04, "Cutter jam"),
    (0x08, "Weak batteries"),
    (0x40, "High-voltage adapter"),
];

/// Error information 2 of the PT-P900 family.
pub const ERROR2_BITS_P900: [(u8, &str); 8] = [
    (0x01, "Replace media (wrong media)"),
    (0x02, "Expansion buffer full"),
    (0x04, "Communication error"),
    (0x08, "Communication buffer full"),
    (0x10, "Cover open"),
    (0x20, "Overheating"),
    (0x40, "Black marking not detected"),
    (0x80, "System error"),
];

/// Error information 1 of the PT-E310BT family.
pub const ERROR1_BITS_E3E5: [(u8, &str); 5] = [
    (0x01, "No media"),
    (0x04, "Cutter jam"),
    (0x08, "Weak batteries"),
    (0x10, "Printer in use"),
    (0x40, "High-voltage adapter"),
];

/// Error information 2 of the PT-E310BT family; cover open on the PT-E510
/// and PT-E560BT only.
pub const ERROR2_BITS_E3E5: [(u8, &str); 6] = [
    (0x01, "Replace media (wrong media)"),
    (0x04, "Communication error"),
    (0x08, "Communication buffer full"),
    (0x10, "Cover open"),
    (0x20, "Overheating"),
    (0x80, "System error"),
];

/// Error bit table: mask and name of each listed bit.
pub type ErrorBits = &'static [(u8, &'static str)];

/// Returns the error information 1 and 2 bit tables of a family; unknown
/// models use the PT-P750W tables.
pub fn error_bits(family: Option<PrinterFamily>) -> (ErrorBits, ErrorBits) {
    match family {
        Some(PrinterFamily::P900) => (&ERROR1_BITS_P900, &ERROR2_BITS_P900),
        Some(PrinterFamily::E3e5) => (&ERROR1_BITS_E3E5, &ERROR2_BITS_E3E5),
        Some(PrinterFamily::P750w | PrinterFamily::H500) | None => (&ERROR1_BITS, &ERROR2_BITS),
    }
}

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
    /// Byte 6, where the model reports a battery level.
    pub battery: Option<BatteryLevel>,
    /// Byte 7, where the model reports an extended error and it is not 00h.
    pub extended_error: Option<ExtendedError>,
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
        let profile = device_profile_by_status_code(raw[4]);
        let kind = |pick: fn(&DeviceProfile) -> StatusByteKind| {
            profile.as_ref().map_or(StatusByteKind::Reserved, pick)
        };
        let battery = (kind(|p| p.protocol.status_byte6) == StatusByteKind::Battery)
            .then_some(BatteryLevel(raw[6]));
        let extended_error = (kind(|p| p.protocol.status_byte7) == StatusByteKind::ExtendedError
            && raw[7] != 0)
            .then(|| ExtendedError::from_code(raw[7]));
        Ok(Self {
            raw,
            model: Model::with_profile(raw[4], profile.as_ref()),
            country: raw[5],
            battery,
            extended_error,
            error1: raw[8],
            error2: raw[9],
            media_width_mm: raw[10],
            media_type: MediaType::for_model(raw[11], profile.as_ref()),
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

    /// Describes model, media, colours, battery and errors in one line,
    /// e.g. `PT-P750W (68h), width code 9, Laminated tape (01h), Yellow (06h)
    /// tape, Black (08h) text, errors: none`. The battery level appears
    /// where the model reports one.
    pub fn summary(&self) -> String {
        let errors = self.errors();
        let battery = self
            .battery
            .map(|b| format!(", battery {b}"))
            .unwrap_or_default();
        format!(
            "{}, width code {}, {}, {} tape, {} text{battery}, errors: {}",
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

    /// Returns the names of all set error bits of the model's tables,
    /// including unlisted ones, then the extended error.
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
        let (table1, table2) = error_bits(self.model.family);
        let mut out = Vec::new();
        bits(self.error1, table1, "Error information 1", &mut out);
        bits(self.error2, table2, "Error information 2", &mut out);
        if let Some(e) = self.extended_error {
            out.push(e.to_string());
        }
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
        assert_eq!(s.model.name.as_deref(), Some("PT-P750W"));
        assert_eq!(s.model.family, Some(PrinterFamily::P750w));
        assert_eq!(s.model.to_string(), "PT-P750W (68h)");
        assert_eq!((s.battery, s.extended_error), (None, None));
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
        // Codes outside the PT-P750W's list stay unknown on it.
        b[11] = 0x15;
        assert_eq!(
            Status::decode(&b).unwrap().media_type,
            MediaType::Unknown(0x15)
        );
        // An unknown model: name, reserved bytes 6/7, every media code.
        b[4] = 0x7A;
        b[6] = 0x02;
        b[7] = 0x21;
        let s = Status::decode(&b).unwrap();
        assert_eq!(s.model.to_string(), "Unknown (7Ah)");
        assert_eq!((s.model.name.clone(), s.model.family), (None, None));
        assert_eq!((s.battery, s.extended_error), (None, None));
        assert_eq!(s.media_type, MediaType::SatinTape);
        assert!(s.model.profile().is_none());
    }

    /// PT-P950NW on 36 mm laminated tape, battery low, cover open, an
    /// adapter pull/insert error and a cooling notification (PT-P900
    /// reference pp. 24–31).
    #[test]
    fn decodes_p900_block() {
        let mut b = sample();
        b[4] = 0x70;
        b[6] = 0x02;
        b[7] = 0x1E;
        b[8] = 0x02;
        b[9] = 0x10 | 0x80;
        b[10] = 36;
        b[11] = 0x01;
        b[18] = 0x05;
        b[22] = 0x03;
        let s = Status::decode(&b).unwrap();
        assert_eq!(s.model.to_string(), "PT-P950NW (70h)");
        assert_eq!(s.model.family, Some(PrinterFamily::P900));
        assert_eq!(s.battery, Some(BatteryLevel(0x02)));
        assert_eq!(s.extended_error, Some(ExtendedError::AdapterPullInsert));
        assert_eq!(s.notification, Notification::CoolingStarted);
        assert_eq!(
            s.errors(),
            [
                "End of media",
                "Cover open",
                "System error",
                "Adapter pull/insert error (1Eh)"
            ]
        );
        assert_eq!(
            s.summary(),
            "PT-P950NW (70h), width code 36, Laminated tape (01h), White (01h) tape, \
             Black (08h) text, battery Low (02h), errors: End of media, Cover open, \
             System error, Adapter pull/insert error (1Eh)"
        );
        for (code, media) in [
            (0x04, MediaType::FabricTape),
            (0x13, MediaType::FleTape),
            (0x14, MediaType::FlexibleIdTape),
            (0x15, MediaType::SatinTape),
            (0x16, MediaType::Unknown(0x16)),
        ] {
            b[11] = code;
            assert_eq!(Status::decode(&b).unwrap().media_type, media, "{code:02X}h");
        }
        // No extended error: byte 7 reads 00h.
        b[7] = 0x00;
        b[6] = 0x04;
        let s = Status::decode(&b).unwrap();
        assert_eq!(s.extended_error, None);
        assert_eq!(s.battery.unwrap().to_string(), "AC adapter (04h)");
        // The PT-P910BT reports levels on the 20h/30h scale.
        b[4] = 0x78;
        b[6] = 0x32;
        let s = Status::decode(&b).unwrap();
        assert_eq!(
            s.battery.unwrap().to_string(),
            "Level 2 (half), AC adapter (32h)"
        );
        // HS tubes are not among the PT-P910BT's media.
        b[11] = 0x11;
        assert_eq!(
            Status::decode(&b).unwrap().media_type,
            MediaType::Unknown(0x11)
        );
    }

    /// PT-E560BT with self-laminating tape on battery level 3, printer in
    /// use, communication error and an unsupported USB power source
    /// (PT-E310BT reference pp. 26–31).
    #[test]
    fn decodes_e3e5_block() {
        let mut b = sample();
        b[4] = 0x7F;
        b[5] = 0x33;
        b[6] = 0x21;
        b[7] = 0x27;
        b[8] = 0x10;
        b[9] = 0x04;
        b[10] = 24;
        b[11] = 0x16;
        b[22] = 0x0C;
        let s = Status::decode(&b).unwrap();
        assert_eq!(s.model.to_string(), "PT-E560BT (7Fh)");
        assert_eq!(s.country, 0x33);
        assert_eq!(s.battery.unwrap().to_string(), "Level 3 (21h)");
        assert_eq!(s.battery.unwrap().ac_adapter(), Some(false));
        assert_eq!(s.extended_error, Some(ExtendedError::UnsupportedUsbPower));
        assert_eq!(s.media_type, MediaType::SelfLaminatingTape);
        assert_eq!(s.notification, Notification::CutWaitFinished);
        assert_eq!(
            s.errors(),
            [
                "Printer in use",
                "Communication error",
                "Unsupported USB power source (27h)"
            ]
        );
        // FLe is a PT-P900-family media.
        b[11] = 0x13;
        assert_eq!(
            Status::decode(&b).unwrap().media_type,
            MediaType::Unknown(0x13)
        );
        // The same bytes 6 and 7 are reserved on a PT-H500.
        b[4] = 0x64;
        let s = Status::decode(&b).unwrap();
        assert_eq!((s.battery, s.extended_error), (None, None));
        assert_eq!(
            s.errors(),
            [
                "Error information 1 bit 4 (not used)",
                "Error information 2 bit 2 (not used)"
            ]
        );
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
