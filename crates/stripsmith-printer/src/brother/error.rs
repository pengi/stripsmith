/// Errors of the Brother protocol codecs.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("[protocol error]: Invalid status length: expected 32 bytes, got {0}")]
    StatusLength(usize),

    #[error(
        "[protocol error]: Invalid status header: expected 80 20 42 30, got {0:02X} {1:02X} {2:02X} {3:02X}"
    )]
    StatusHeader(u8, u8, u8, u8),

    #[error("[compression error]: Truncated PackBits data at offset {0}")]
    PackBitsTruncated(usize),

    #[error("[media error]: Unknown tape width: {0} mm")]
    UnknownTapeWidth(u8),

    #[error("[raster error]: Invalid bitmap row width: {got} dots, print area {max} dots")]
    RowTooWide { got: usize, max: usize },
}
