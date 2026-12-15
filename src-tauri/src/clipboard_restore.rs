//! macOS: puts the user's clipboard back in the background after a paste.
//!
//! A paste only queues the keystroke; the target reads the clipboard whenever
//! it gets to it, and nothing says when that was. Restoring too early makes it
//! paste the old clipboard (#502), so the restore waits
//! `clipboard_restore_delay_ms` on a background thread and the paste returns
//! at once. Both clipboard paste paths finish here: the plain one counting the
//! delay from the keystroke, reliable paste from the transcript's read.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use log::info;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString};
use objc2_foundation::{NSArray, NSInteger, NSString};
use tauri::AppHandle;

use crate::clipboard::SavedClipboard;

struct Pending<T> {
    id: u64,
    saved: T,
    /// The pasteboard's changeCount with the transcript on it.
    change_count: NSInteger,
}

static PENDING: Mutex<Option<Pending<SavedClipboard>>> = Mutex::new(None);
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// Only the count returned when taking ownership identifies our write.
/// Reading changeCount after writing can pick up a concurrent user's copy.
fn write_owned(
    board: &NSPasteboard,
    expected: NSInteger,
    write: impl FnOnce() -> bool,
    rollback: impl FnOnce(),
) -> Result<NSInteger, String> {
    if board.changeCount() != expected {
        return Err("Clipboard changed before publishing the transcript".into());
    }
    let count = board.clearContents();
    if !write() {
        if board.changeCount() == count {
            rollback();
        }
        return Err("Failed to write the transcript to the pasteboard".into());
    }
    Ok(count)
}

/// Prepare the text and any reliable-paste markers before clearing the board,
/// so publishing them takes a single write.
pub(crate) fn publish(
    board: &NSPasteboard,
    expected: NSInteger,
    text: &str,
    markers: &[&str],
    rollback: impl FnOnce(),
) -> Result<NSInteger, String> {
    let item = NSPasteboardItem::new();
    // SAFETY: NSPasteboardTypeString is a read-only framework static.
    let prepared = item
        .setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
        && markers.iter().all(|marker| {
            item.setString_forType(&NSString::from_str(""), &NSString::from_str(marker))
        });
    if !prepared {
        if board.changeCount() == expected {
            rollback();
        }
        return Err("Failed to prepare pasteboard text".into());
    }
    let items = NSArray::from_retained_slice(&[ProtocolObject::from_retained(item)]);
    write_owned(board, expected, || board.writeObjects(&items), rollback)
}

pub(crate) fn still_ours(count: NSInteger) -> bool {
    NSPasteboard::generalPasteboard().changeCount() == count
}

/// The clipboard to restore after a new paste, and cancels the pending
/// restore. While one is pending and the previous transcript is still on the
/// clipboard, that is the clipboard it would have brought back.
pub(crate) fn take_saved(app: &AppHandle) -> (SavedClipboard, NSInteger) {
    let mut slot = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
    let count = NSPasteboard::generalPasteboard().changeCount();
    let saved = take_owned(&mut slot, None, count);
    drop(slot);
    (saved.unwrap_or_else(|| SavedClipboard::read(app)), count)
}

// A new paste takes over any pending restore. A timer can only take its own.
fn take_owned<T>(slot: &mut Option<Pending<T>>, timer: Option<u64>, count: NSInteger) -> Option<T> {
    slot.take_if(|p| timer.is_none_or(|id| id == p.id))
        .filter(|p| p.change_count == count)
        .map(|p| p.saved)
}

fn remaining_delay(delay_ms: u64, elapsed: Duration) -> Duration {
    Duration::from_millis(delay_ms).saturating_sub(elapsed)
}

/// Restores `saved` `clipboard_restore_delay_ms` after `since`, unless the
/// clipboard changed from `change_count` by then (the user copied something)
/// or a newer paste took the restore over (`take_saved`).
pub(crate) fn schedule(
    app: &AppHandle,
    saved: SavedClipboard,
    change_count: NSInteger,
    since: Instant,
) {
    let delay_ms = crate::settings::get_settings(app).clipboard_restore_delay_ms;
    let delay = remaining_delay(delay_ms, since.elapsed());
    info!("[paste] restoring previous clipboard in {delay:?}");
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let mut slot = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
    *slot = Some(Pending {
        id,
        saved,
        change_count,
    });
    drop(slot);

    let app = app.clone();
    thread::spawn(move || {
        thread::sleep(delay);
        // Held while restoring, so a paste starting now waits for it.
        let mut slot = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
        let count = NSPasteboard::generalPasteboard().changeCount();
        if let Some(saved) = take_owned(&mut slot, Some(id), count) {
            saved.restore(&app);
            info!("[paste] restored previous clipboard");
        } else {
            info!("[paste] clipboard changed or paste superseded; leaving it untouched");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_board(test: impl FnOnce(&NSPasteboard)) {
        let board = NSPasteboard::pasteboardWithUniqueName();
        test(&board);
        // SAFETY: This is a private test board, never the general pasteboard.
        unsafe {
            let _: () = objc2::msg_send![&*board, releaseGlobally];
        }
    }

    #[test]
    fn copy_between_write_and_return_is_not_our_generation() {
        with_board(|board| {
            // SAFETY: NSPasteboardTypeString is a read-only framework static.
            let ty = unsafe { NSPasteboardTypeString };
            let count = write_owned(
                board,
                board.changeCount(),
                || {
                    assert!(board.setString_forType(&NSString::from_str("dictation"), ty));
                    // Even a copy of identical text is a new owner.
                    board.clearContents();
                    board.setString_forType(&NSString::from_str("dictation"), ty)
                },
                || panic!("unexpected rollback"),
            )
            .unwrap();
            let mut slot = Some(Pending {
                id: 1,
                change_count: count,
                saved: "original",
            });
            assert_eq!(take_owned(&mut slot, Some(1), board.changeCount()), None);
        });
    }

    #[test]
    fn failed_write_only_rolls_back_its_own_clear() {
        with_board(|board| {
            let mut restored = false;
            assert!(write_owned(board, board.changeCount(), || false, || restored = true).is_err());
            assert!(restored);
            let before = board.changeCount();
            assert!(write_owned(
                board,
                before,
                || {
                    board.clearContents();
                    false
                },
                || panic!("new copy overwritten")
            )
            .is_err());
            assert!(write_owned(board, before, || panic!("stale snapshot"), || panic!()).is_err());
        });
    }

    #[test]
    fn overlapping_pastes_keep_the_original_until_the_latest_timer() {
        with_board(|board| {
            let first = publish(board, board.changeCount(), "first", &[], || panic!()).unwrap();
            let mut slot = Some(Pending {
                id: 1,
                change_count: first,
                saved: "original",
            });
            let saved = take_owned(&mut slot, None, board.changeCount()).unwrap();
            let markers = ["org.nspasteboard.ConcealedType"];
            let second = publish(board, first, "second", &markers, || panic!()).unwrap();
            slot = Some(Pending {
                id: 2,
                change_count: second,
                saved,
            });
            assert_eq!(take_owned(&mut slot, Some(1), board.changeCount()), None);
            // SAFETY: NSPasteboardTypeString is a read-only framework static.
            let ty = unsafe { NSPasteboardTypeString };
            assert_eq!(board.stringForType(ty).unwrap().to_string(), "second");
            assert!(board
                .stringForType(&NSString::from_str(markers[0]))
                .is_some());
            assert_eq!(
                take_owned(&mut slot, Some(2), board.changeCount()),
                Some("original")
            );
            assert!(slot.is_none());
        });
    }

    #[test]
    fn copy_before_a_second_paste_discards_the_stale_snapshot() {
        let mut slot = Some(Pending {
            id: 1,
            change_count: 5,
            saved: "original",
        });
        assert_eq!(take_owned(&mut slot, None, 6), None);
        assert!(slot.is_none());
    }

    #[test]
    fn early_clipboard_manager_read_leaves_time_for_a_slow_target() {
        let delay = crate::settings::get_default_settings().clipboard_restore_delay_ms;
        let quiet = crate::paste_tx::QUIET_PERIOD;
        assert_eq!(remaining_delay(delay, quiet), Duration::from_millis(800));
        assert_eq!(
            remaining_delay(delay, Duration::from_secs(2)),
            Duration::ZERO
        );
    }
}
