//! Byte-for-byte snapshot of the macOS general pasteboard.
//!
//! Restoring a copied image through `tauri-plugin-clipboard-manager` (arboard)
//! decodes it to raw RGBA and writes it back as an `NSImage`, which AppKit
//! stores as uncompressed `public.tiff`: a 300 KB PNG screenshot comes back as
//! several megabytes and loses its `public.png` representation (#2651).
//!
//! Instead, when the pasteboard holds an image, this copies every
//! `(type, data)` representation of every pasteboard item and writes them
//! back unchanged, the same way `paste_tx/windows.rs` snapshots raw clipboard
//! formats on Windows. Other non-text content is left to the existing path,
//! which only restores images.

use log::info;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSImage, NSPasteboard, NSPasteboardItem, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSString};

/// Give up on a snapshot larger than this; the caller falls back to the
/// lossy image path rather than holding a huge copy in memory
/// (the same cap as `paste_tx/windows.rs`).
const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

/// File promises only work while the source app still holds the original
/// drag/copy session, so replaying their data would hand out dead promises.
const SKIPPED_TYPE_PREFIXES: [&str; 2] =
    ["com.apple.pasteboard.promised-", "com.apple.NSFilePromise"];

fn is_skipped(pasteboard_type: &str) -> bool {
    SKIPPED_TYPE_PREFIXES
        .iter()
        .any(|prefix| pasteboard_type.starts_with(prefix))
}

/// A pasteboard's items, each as its list of `(UTI, bytes)`.
/// Plain Rust data, so it can move between threads.
pub struct PasteboardSnapshot {
    items: Vec<Vec<(String, Vec<u8>)>>,
}

impl PasteboardSnapshot {
    /// Copies `pasteboard` if it holds an image. `Ok(None)` means there is no
    /// image to restore; `Err` means the copy would exceed [`MAX_SNAPSHOT_BYTES`].
    pub fn capture(pasteboard: &NSPasteboard) -> Result<Option<Self>, String> {
        if pasteboard
            .availableTypeFromArray(&NSImage::imageUnfilteredTypes())
            .is_none()
        {
            return Ok(None);
        }
        let Some(pasteboard_items) = pasteboard.pasteboardItems() else {
            return Ok(None);
        };

        let mut total_bytes = 0usize;
        let mut items = Vec::with_capacity(pasteboard_items.count());
        for item in pasteboard_items.iter() {
            let mut representations = Vec::new();
            for pasteboard_type in item.types().iter() {
                let name = pasteboard_type.to_string();
                if is_skipped(&name) {
                    continue;
                }
                let Some(data) = item.dataForType(&pasteboard_type) else {
                    continue;
                };
                total_bytes += data.len();
                if total_bytes > MAX_SNAPSHOT_BYTES {
                    return Err(format!(
                        "clipboard is larger than {MAX_SNAPSHOT_BYTES} bytes"
                    ));
                }
                representations.push((name, data.to_vec()));
            }
            if !representations.is_empty() {
                items.push(representations);
            }
        }

        if items.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self { items }))
    }

    /// Replaces `pasteboard`'s contents with the snapshot.
    pub fn restore(&self, pasteboard: &NSPasteboard) -> Result<(), String> {
        let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = self
            .items
            .iter()
            .map(|representations| {
                let item = NSPasteboardItem::new();
                for (pasteboard_type, bytes) in representations {
                    item.setData_forType(
                        &NSData::with_bytes(bytes),
                        &NSString::from_str(pasteboard_type),
                    );
                }
                ProtocolObject::from_retained(item)
            })
            .collect();

        pasteboard.clearContents();
        if pasteboard.writeObjects(&NSArray::from_retained_slice(&objects)) {
            info!("Restored {} clipboard item(s)", self.items.len());
            Ok(())
        } else {
            Err("NSPasteboard writeObjects: failed".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes one item with the given `(type, bytes)` representations.
    fn write_item(pasteboard: &NSPasteboard, representations: &[(&str, &[u8])]) {
        let item = NSPasteboardItem::new();
        for (pasteboard_type, bytes) in representations {
            item.setData_forType(
                &NSData::with_bytes(bytes),
                &NSString::from_str(pasteboard_type),
            );
        }
        pasteboard.clearContents();
        assert!(pasteboard.writeObjects(&NSArray::from_retained_slice(&[
            ProtocolObject::from_retained(item)
        ])));
    }

    /// Frees a `pasteboardWithUniqueName` pasteboard (not bound by objc2-app-kit).
    fn release(pasteboard: &NSPasteboard) {
        let _: () = unsafe { objc2::msg_send![pasteboard, releaseGlobally] };
    }

    fn data(pasteboard: &NSPasteboard, pasteboard_type: &str) -> Option<Vec<u8>> {
        pasteboard
            .dataForType(&NSString::from_str(pasteboard_type))
            .map(|data| data.to_vec())
    }

    #[test]
    fn image_is_restored_byte_for_byte() {
        // A private pasteboard, so the test never touches the user's clipboard.
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        let png: &[u8] = b"\x89PNG\r\n\x1a\n stand-in image bytes";
        let source: &[u8] = b"https://example.com/screenshot";
        write_item(&pasteboard, &[("public.png", png), ("public.url", source)]);

        let snapshot = PasteboardSnapshot::capture(&pasteboard)
            .expect("under the size cap")
            .expect("pasteboard holds an image");
        pasteboard.clearContents();
        pasteboard.setString_forType(&NSString::from_str("transcript"), unsafe {
            objc2_app_kit::NSPasteboardTypeString
        });
        snapshot.restore(&pasteboard).expect("restore succeeds");

        assert_eq!(data(&pasteboard, "public.png").as_deref(), Some(png));
        assert_eq!(data(&pasteboard, "public.url").as_deref(), Some(source));
        assert_eq!(data(&pasteboard, "public.utf8-plain-text"), None);
        release(&pasteboard);
    }

    #[test]
    fn pasteboard_without_an_image_is_not_captured() {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        write_item(&pasteboard, &[("public.html", b"<b>bold</b>")]);

        assert!(PasteboardSnapshot::capture(&pasteboard)
            .expect("under the size cap")
            .is_none());
        release(&pasteboard);
    }

    #[test]
    fn file_promise_types_are_skipped() {
        assert!(is_skipped("com.apple.pasteboard.promised-file-url"));
        assert!(is_skipped("com.apple.NSFilePromiseItemMetaData"));
        assert!(!is_skipped("public.png"));
        assert!(!is_skipped("public.utf8-plain-text"));
    }
}
