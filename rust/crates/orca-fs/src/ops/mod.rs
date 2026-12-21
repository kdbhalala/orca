//! Workspace filesystem operations, path safety, previews, and trash support (T26).

pub mod listing;
pub mod path_guard;
pub mod preview;
pub mod read;
pub mod write;

use std::io;

use thiserror::Error;

pub use listing::{
    DirEntry, FileEntryType, FileStat, ListDirOptions, ListDirResult, compare_dir_entries,
    compare_file_names, list_dir, list_dir_sync, paths_exist_sync, stat_path, stat_path_sync,
};
pub use path_guard::{
    ResolveOptions, WorkspacePathGuard, assert_windows_usable_entry_name, canonicalize_clean,
    is_descendant_or_equal_exact, is_windows_reserved_device_name, is_windows_unusable_name,
    join_safe_relative_path, normalize_lexical, strip_prefix_clean, strip_windows_verbatim,
};
pub use preview::{
    FilePreviewDescriptor, FilePreviewKind, FilePreviewResult, IMAGE_SIGNATURE_BYTES,
    ImageFileSignature, MAX_RASTER_IMAGE_PREVIEW_DIMENSION_PX, MAX_RASTER_IMAGE_PREVIEW_PIXELS,
    PreviewOptions, RASTER_IMAGE_PREVIEW_HEADER_MAX_BYTES, RasterImageDimensions,
    assert_raster_image_within_limits, detect_image_file_extension, detect_image_file_signature,
    file_preview_extension, file_preview_for_path, image_or_pdf_mime_type,
    is_known_raster_image_mime_type, is_valid_raster_dimensions, media_mime_type,
    previewable_binary_byte_limit, read_file_preview, read_file_preview_sync, read_png_dimensions,
    read_raster_image_dimensions,
};
pub use read::{
    BINARY_FILE_EXTENSIONS, BINARY_PROBE_BYTES, FileReadChunkResult,
    LOCAL_PREVIEWABLE_BINARY_MAX_BYTES, MAX_PREVIEWABLE_BINARY_SIZE, MAX_READ_CHUNK_BYTES,
    MAX_TEXT_FILE_SIZE, MOBILE_FILE_READ_MAX_BYTES, ReadFileResult, has_binary_file_extension,
    is_binary_buffer, read_file, read_file_chunk, read_file_chunk_sync, read_file_sync,
};
pub use write::{
    FileWriteDiskConflict, FileWriteDiskPrecondition, FileWriteResult, copy_file_sync,
    create_dir_no_clobber_sync, create_dir_sync, create_file_sync, delete_path, delete_path_sync,
    disk_baseline_signature, move_to_trash, move_to_trash_sync, rename_no_clobber_sync, write_file,
    write_file_base64_sync, write_file_if_unchanged_sync, write_file_sync,
};

#[derive(Debug, Error)]
pub enum FsError {
    #[error("path is outside allowed workspace directories: {0}")]
    PathOutsideAllowedRoots(String),
    #[error("invalid path: {0}")]
    InvalidPath(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("not a regular file")]
    NotARegularFile,
    #[error("cannot write to a directory")]
    IsADirectory,
    #[error("file too large: {actual} bytes exceeds {limit} byte limit")]
    FileTooLarge { actual: u64, limit: u64 },
    #[error("invalid file read range: offset={offset}, length={length}")]
    InvalidRange { offset: u64, length: usize },
    #[error("invalid image preview: {0}")]
    InvalidImagePreview(String),
    #[error("path already exists: {0}")]
    AlreadyExists(String),
    #[error("move to trash failed: {0}")]
    Trash(String),
    #[error("background task failed: {0}")]
    Join(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}
