pub mod exact_tiles;
#[cfg(feature = "h264")]
pub mod h264;
pub mod motion;
pub mod wire;

pub use exact_tiles::{
    validate_dimensions, ExactError, ExactFrame, ExactPacket, ExactTileDecoder, ExactTileEncoder,
    FrameBegin, FrameEnd, TileBatch, TileEncoding, TileRect, MAX_EDGE, MAX_PIXELS, TILE_SIZE,
};
#[cfg(feature = "h264")]
pub use h264::{
    DecodedH264Frame, EncodedH264Frame, H264Decoder, H264Encoder, NativeFrameRef,
    SourcePixelFormat,
};
pub use motion::{
    downsample_2x_rgb24, encode_motion_jpeg, EncodedMotionFrame, MediaMode,
    MOTION_DEFAULT_QUALITY, MOTION_DIRTY_TILE_THRESHOLD,
};
pub use wire::{
    FileEntryMeta, HostActionKind, SessionMessage, StreamDescriptor, WireError, MAX_FILE_CHUNK_BYTES,
};
