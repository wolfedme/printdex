//! Attempt photos: copied into Printdex's data folder, never left in the
//! library (v1 design §6, §8).

use std::path::{Path, PathBuf};

use crate::error::{CoreError, Result};
use crate::ids::{AttemptId, PhotoId};

/// Largest photo accepted, in bytes.
pub const MAX_PHOTO_BYTES: u64 = 25 * 1024 * 1024;

/// Largest photo accepted, in pixels (width × height): a small file can
/// declare a picture that takes gigabytes to decode.
pub const MAX_PHOTO_PIXELS: u64 = 100_000_000;

/// Longest edge, in pixels, of the copy of a photo the app shows.
pub const DISPLAY_EDGE: u32 = 2048;

/// Most memory one display-copy decode may allocate.
const DECODE_MAX_ALLOC: u64 = 512 << 20;

/// Display copies decoded at once, engine-wide: with [`DECODE_MAX_ALLOC`]
/// each, about 1 GiB at most, and the rest of the CPU pool stays free for
/// thumbnails.
pub(crate) const DISPLAY_DECODES: u32 = 2;

/// Folder under the photo folder that holds display copies.
pub(crate) const DISPLAY_DIR: &str = "display";

/// The stored file extension for an image's bytes, by content (not name).
pub fn photo_extension(head: &[u8]) -> Option<&'static str> {
    match image::guess_format(head).ok()? {
        image::ImageFormat::Png => Some("png"),
        image::ImageFormat::Jpeg => Some("jpg"),
        image::ImageFormat::WebP => Some("webp"),
        _ => None,
    }
}

/// Copies `src` into `<photo_dir>/<attempt>/<photo>.<ext>`. Blocking.
/// Returns the stored file name. A full disk is
/// [`CoreError::DiskFull`] with `photo_dir`, and leaves no file (nor a new,
/// empty attempt folder) behind.
pub fn store_photo(
    photo_dir: &Path,
    attempt: AttemptId,
    photo: PhotoId,
    src: &Path,
) -> Result<String> {
    use std::io::Read;
    let io = |source| CoreError::Io {
        path: src.to_path_buf(),
        source,
    };
    let meta = std::fs::metadata(src).map_err(io)?;
    if !meta.is_file() || meta.len() > MAX_PHOTO_BYTES {
        return Err(CoreError::PhotoInvalid);
    }
    let mut head = [0_u8; 32];
    let n = crate::fsx::open_regular(src)
        .and_then(|mut f| f.read(&mut head))
        .map_err(io)?;
    let ext = photo_extension(head.get(..n).unwrap_or_default()).ok_or(CoreError::PhotoInvalid)?;
    check_pixels(header(src)?)?;
    let dir = photo_dir.join(attempt.to_string());
    let full = |path: PathBuf, source: std::io::Error| {
        if crate::fsx::is_storage_full(&source) {
            CoreError::DiskFull(photo_dir.to_path_buf())
        } else {
            CoreError::Io { path, source }
        }
    };
    std::fs::create_dir_all(&dir).map_err(|e| full(dir.clone(), e))?;
    let name = format!("{photo}.{ext}");
    let dest = dir.join(&name);
    if let Err(e) = crate::fsx::copy_file_durable(src, &dest) {
        // Only goes when empty: the attempt's other photos stay.
        let _ = std::fs::remove_dir(&dir);
        return Err(full(dest, e));
    }
    Ok(name)
}

/// What an image file's header declares, read from the header only.
#[derive(Clone, Copy)]
struct Header {
    width: u32,
    height: u32,
    /// Bytes each decoded pixel takes (8 for 16-bit RGBA).
    bytes_per_pixel: u64,
}

fn header(path: &Path) -> Result<Header> {
    use image::ImageDecoder;
    let decoder = image::ImageReader::open(path)
        .map_err(|source| CoreError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .with_guessed_format()
        .map_err(|_| CoreError::PhotoInvalid)?
        .into_decoder()
        .map_err(|_| CoreError::PhotoInvalid)?;
    let (width, height) = decoder.dimensions();
    Ok(Header {
        width,
        height,
        bytes_per_pixel: u64::from(decoder.color_type().bytes_per_pixel()),
    })
}

/// Whether `src` can be stored as a print photo, read only as far as its
/// header: [`CoreError::PhotoInvalid`] or [`CoreError::PhotoTooLarge`]
/// when not. Lets a form refuse a photo as soon as it is picked. Blocking.
pub fn check_photo(src: &Path) -> Result<()> {
    let meta = std::fs::metadata(src).map_err(|source| CoreError::Io {
        path: src.to_path_buf(),
        source,
    })?;
    if !meta.is_file() || meta.len() > MAX_PHOTO_BYTES {
        return Err(CoreError::PhotoInvalid);
    }
    check_pixels(header(src)?)
}

/// [`CoreError::PhotoTooLarge`] when the picture is over
/// [`MAX_PHOTO_PIXELS`], or its decoded pixels over what a display copy
/// may allocate ([`DECODE_MAX_ALLOC`]; a 16-bit photo takes 6 or 8 bytes
/// a pixel), so a stored photo can always be shown.
fn check_pixels(h: Header) -> Result<()> {
    let pixels = u64::from(h.width) * u64::from(h.height);
    if pixels > MAX_PHOTO_PIXELS || pixels.saturating_mul(h.bytes_per_pixel) > DECODE_MAX_ALLOC {
        return Err(CoreError::PhotoTooLarge {
            width: h.width,
            height: h.height,
        });
    }
    Ok(())
}

/// Extensions a display copy can have.
const DISPLAY_EXTS: [&str; 2] = ["jpg", "png"];

/// The display copy's file stem for `src`: a hash of its path, size and
/// modification time.
fn display_stem(src: &Path, meta: &std::fs::Metadata) -> String {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let mut key = src.to_string_lossy().into_owned().into_bytes();
    key.extend_from_slice(&meta.len().to_le_bytes());
    key.extend_from_slice(&mtime.to_le_bytes());
    format!("{:016x}", xxhash_rust::xxh3::xxh3_64(&key))
}

fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> CoreError {
    let path = path.to_path_buf();
    move |source| CoreError::Io { path, source }
}

/// The file to show for the photo at `src` when no decode is needed: `src`
/// itself when its long edge is at most [`DISPLAY_EDGE`], or its display
/// copy in `display_dir` when one was made. `None` when a copy must be
/// made ([`display_copy`]). Blocking; reads only the file header.
pub fn display_ready(display_dir: &Path, src: &Path) -> Result<Option<PathBuf>> {
    let meta = std::fs::metadata(src).map_err(io_at(src))?;
    if !meta.is_file() || meta.len() > MAX_PHOTO_BYTES {
        return Err(CoreError::PhotoInvalid);
    }
    let head = header(src)?;
    check_pixels(head)?;
    if head.width.max(head.height) <= DISPLAY_EDGE {
        return Ok(Some(src.to_path_buf()));
    }
    let stem = display_stem(src, &meta);
    Ok(DISPLAY_EXTS
        .iter()
        .map(|ext| display_dir.join(format!("{stem}.{ext}")))
        .find(|done| done.is_file()))
}

/// The file to show for the photo at `src`: what [`display_ready`] gives,
/// otherwise a new copy scaled to [`DISPLAY_EDGE`] on the long edge, written
/// to `display_dir`. Blocking and CPU-heavy.
///
/// Memory: the decode is held to [`DECODE_MAX_ALLOC`] by `image::Limits`.
/// The scaled image is made straight from the decoded one (no full-size
/// copy), and the EXIF orientation is applied to the scaled image, so the
/// full-size picture is never held twice. Scaling into a square box and
/// then turning gives the same picture as turning and then scaling.
///
/// The copy is named by a hash of `src`'s path, size and modification time,
/// so a changed file gets a new copy.
pub fn display_copy(display_dir: &Path, src: &Path) -> Result<PathBuf> {
    if let Some(ready) = display_ready(display_dir, src)? {
        return Ok(ready);
    }
    let meta = std::fs::metadata(src).map_err(io_at(src))?;
    let stem = display_stem(src, &meta);

    use image::ImageDecoder;
    let mut reader = image::ImageReader::open(src)
        .map_err(io_at(src))?
        .with_guessed_format()
        .map_err(|_| CoreError::PhotoInvalid)?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(DECODE_MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| CoreError::PhotoInvalid)?;
    let orientation = decoder.orientation().ok();
    let img = image::DynamicImage::from_decoder(decoder).map_err(|_| CoreError::PhotoInvalid)?;
    let mut small = img.thumbnail(DISPLAY_EDGE, DISPLAY_EDGE);
    drop(img);
    if let Some(o) = orientation {
        small.apply_orientation(o);
    }
    let mut out = std::io::Cursor::new(Vec::new());
    let ext = if small.color().has_alpha() {
        small
            .to_rgba8()
            .write_to(&mut out, image::ImageFormat::Png)
            .map_err(|_| CoreError::PhotoInvalid)?;
        "png"
    } else {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)
            .encode_image(&small.to_rgb8())
            .map_err(|_| CoreError::PhotoInvalid)?;
        "jpg"
    };
    let dest = display_dir.join(format!("{stem}.{ext}"));
    let full = |path: PathBuf, source: std::io::Error| {
        if crate::fsx::is_storage_full(&source) {
            CoreError::DiskFull(display_dir.to_path_buf())
        } else {
            CoreError::Io { path, source }
        }
    };
    std::fs::create_dir_all(display_dir).map_err(|e| full(display_dir.to_path_buf(), e))?;
    crate::fsx::durable_write(&dest, &out.into_inner(), crate::fsx::Durability::Cache)
        .map_err(|e| full(dest.clone(), e))?;
    Ok(dest)
}

/// Deletes stored photo files and empty attempt folders. Blocking; errors are
/// logged.
pub fn delete_files(paths: &[std::path::PathBuf]) {
    for p in paths {
        drop_display_copies(p);
        // Safe because callers pass only photos whose rows a delete (here or synced) already removed.
        if let Err(e) = std::fs::remove_file(p)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %p.display(), error = %e, "cannot delete photo");
        }
        if let Some(dir) = p.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Where photos a sync deleted wait, beside `photos/` in the data folder.
pub const DELETED_DIR: &str = "photos-deleted";

/// How long photos a sync deleted are kept before they go for good.
pub const KEEP_DELETED: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);

/// Moves stored photo files that another computer deleted (through sync)
/// to `photos-deleted/`, named `<ms>-<attempt>-<file>`, for
/// [`KEEP_DELETED`]: a deletion made by mistake elsewhere can still be
/// undone by hand (#154). A photo that can't be moved stays where it is.
/// Blocking; errors are logged.
pub fn set_aside_files(paths: &[std::path::PathBuf]) {
    let now = crate::time::now_ms();
    for p in paths {
        let (Some(attempt_dir), Some(name)) = (p.parent(), p.file_name()) else {
            continue;
        };
        let Some(data_dir) = attempt_dir.parent().and_then(Path::parent) else {
            continue;
        };
        if !p.exists() {
            continue;
        }
        drop_display_copies(p);
        let attempt = attempt_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = data_dir.join(DELETED_DIR);
        let to = dir.join(format!("{now}-{attempt}-{}", name.to_string_lossy()));
        let moved =
            std::fs::create_dir_all(&dir).and_then(|()| crate::fsx::rename_no_replace(p, &to));
        if let Err(e) = moved {
            tracing::warn!(path = %p.display(), error = %e, "cannot set a photo deleted by sync aside; left in place");
            continue;
        }
        let _ = std::fs::remove_dir(attempt_dir);
    }
}

/// Removes photos a sync deleted more than [`KEEP_DELETED`] ago (by the
/// time in their name; a name without one is left). Blocking.
pub fn prune_deleted(data_dir: &Path, now_ms: i64) {
    let Ok(rd) = std::fs::read_dir(data_dir.join(DELETED_DIR)) else {
        return;
    };
    let keep_ms = i64::try_from(KEEP_DELETED.as_millis()).unwrap_or(i64::MAX);
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(ms) = name.split('-').next().and_then(|m| m.parse::<i64>().ok()) else {
            continue;
        };
        if now_ms.saturating_sub(ms) > keep_ms
            // Safe because these photos were deleted on another computer over 30 days ago and kept only as a grace copy.
            && let Err(err) = std::fs::remove_file(e.path())
        {
            tracing::warn!(path = %e.path().display(), error = %err, "cannot remove an old deleted photo");
        }
    }
}

/// How long a display copy no stored photo claims is kept: a photo just
/// picked in a form that isn't saved yet has its copy for that long.
pub const ORPHAN_GRACE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// Whether `name` is a display copy's own name: a 16-digit hex stem and a
/// display extension.
fn is_display_name(name: &str) -> bool {
    name.split_once('.').is_some_and(|(stem, ext)| {
        stem.len() == 16
            && stem.bytes().all(|b| b.is_ascii_hexdigit())
            && DISPLAY_EXTS.contains(&ext)
    })
}

/// Removes display copies in `display_dir` that belong to none of the
/// `stored` photos (the database's rows) and are older than `grace`: copies
/// of form picks never saved, of photos rewritten or deleted, and of photos
/// from before the data folder moved (the copy's name hashes the path).
/// Files not named like a display copy are left. Returns how many went.
/// Blocking; stats every stored photo.
pub fn sweep_display_copies(
    display_dir: &Path,
    stored: &[PathBuf],
    grace: std::time::Duration,
) -> usize {
    let Ok(rd) = std::fs::read_dir(display_dir) else {
        return 0;
    };
    let keep: std::collections::HashSet<String> = stored
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok().map(|m| display_stem(p, &m)))
        .collect();
    let now = std::time::SystemTime::now();
    let mut removed = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !is_display_name(&name) {
            continue;
        }
        let stem = name.split('.').next().unwrap_or_default();
        if keep.contains(stem) {
            continue;
        }
        let Ok(meta) = e.metadata() else { continue };
        let young = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_none_or(|age| age < grace);
        if !meta.is_file() || young {
            continue;
        }
        // Safe because this is a display copy (rebuilt from its photo when
        // needed) that no stored photo uses.
        match std::fs::remove_file(e.path()) {
            Ok(()) => removed += 1,
            Err(err) => {
                tracing::warn!(path = %e.path().display(), error = %err, "cannot remove an unused display copy");
            }
        }
    }
    removed
}

/// Removes the display copies of the stored photo at `p`, which are
/// rebuilt from it when needed.
fn drop_display_copies(p: &Path) {
    // A stored photo is `<photo_dir>/<attempt>/<file>`; its display
    // copy, if any, is in `<photo_dir>/display/`.
    if let (Ok(meta), Some(photo_dir)) = (std::fs::metadata(p), p.parent().and_then(Path::parent)) {
        let stem = display_stem(p, &meta);
        for ext in DISPLAY_EXTS {
            // Safe because the name is this photo's own display-copy hash.
            let _ = std::fs::remove_file(photo_dir.join(DISPLAY_DIR).join(format!("{stem}.{ext}")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Photos a sync deleted wait 30 days in `photos-deleted/`, then go.
    #[test]
    fn sweep_keeps_claimed_and_young_copies_only() {
        let dir = tempfile::tempdir().unwrap();
        let stored = dir.path().join("a1").join("p.jpg");
        std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
        std::fs::write(&stored, b"photo").unwrap();
        let display = dir.path().join(DISPLAY_DIR);
        std::fs::create_dir_all(&display).unwrap();
        let mine = display_stem(&stored, &std::fs::metadata(&stored).unwrap());
        let kept = display.join(format!("{mine}.jpg"));
        let orphan = display.join("0123456789abcdef.png");
        let foreign = display.join("notes.txt");
        for f in [&kept, &orphan, &foreign] {
            std::fs::write(f, b"x").unwrap();
        }
        // Young: an unsaved pick's copy stays within the grace.
        let hour = std::time::Duration::from_secs(3600);
        assert_eq!(
            sweep_display_copies(&display, std::slice::from_ref(&stored), hour),
            0
        );
        assert!(orphan.exists());
        assert_eq!(
            sweep_display_copies(&display, &[stored], std::time::Duration::ZERO),
            1
        );
        assert!(kept.exists(), "the stored photo's copy stays");
        assert!(!orphan.exists());
        assert!(foreign.exists(), "only display-copy names are touched");
        // A missing folder is nothing to do.
        assert_eq!(
            sweep_display_copies(&dir.path().join("nope"), &[], std::time::Duration::ZERO),
            0
        );
    }

    #[test]
    fn synced_deletes_are_kept_for_a_while() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let attempt = data.join("photos").join("att1");
        std::fs::create_dir_all(&attempt).unwrap();
        let photo = attempt.join("a.jpg");
        std::fs::write(&photo, b"jpeg").unwrap();
        set_aside_files(std::slice::from_ref(&photo));
        assert!(!photo.exists() && !attempt.exists());
        let kept: Vec<_> = std::fs::read_dir(data.join(DELETED_DIR))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].ends_with("-att1-a.jpg"), "{kept:?}");
        let now = crate::time::now_ms();
        prune_deleted(data, now);
        assert_eq!(
            std::fs::read_dir(data.join(DELETED_DIR)).unwrap().count(),
            1
        );
        let month = i64::try_from(KEEP_DELETED.as_millis()).unwrap();
        prune_deleted(data, now + month + 1000);
        assert_eq!(
            std::fs::read_dir(data.join(DELETED_DIR)).unwrap().count(),
            0
        );
        // A photo already gone is skipped quietly.
        set_aside_files(&[attempt.join("gone.jpg")]);
    }

    fn png() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn stores_by_content_type() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("photo.jpeg");
        std::fs::write(&src, png()).unwrap();
        let (a, p) = (AttemptId::new(), PhotoId::new());
        let name = store_photo(&d.path().join("photos"), a, p, &src).unwrap();
        assert_eq!(name, format!("{p}.png"));
        assert!(
            d.path()
                .join("photos")
                .join(a.to_string())
                .join(&name)
                .is_file()
        );
    }

    #[test]
    fn rejects_non_images() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("notes.png");
        std::fs::write(&src, b"hello, not a png").unwrap();
        assert!(matches!(
            store_photo(d.path(), AttemptId::new(), PhotoId::new(), &src),
            Err(CoreError::PhotoInvalid)
        ));
    }
}
