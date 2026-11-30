//! The player slot: one mpv at a time, from the moment one is about to be
//! spawned until it has been reaped.

use super::*;

/// The player slot: busy from the moment an mpv is about to be spawned until
/// it has been reaped, with its process once there is one. A new player waits
/// for it to be free, so two mpv processes never overlap (they would fight
/// over the screen and the sound). Reaping does not wait on Jellyfin.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Slot {
    busy: bool,
    pid: Option<u32>,
}

pub(super) static PLAYER_BUSY: (std::sync::Mutex<Slot>, std::sync::Condvar) =
    (std::sync::Mutex::new(Slot { busy: false, pid: None }), std::sync::Condvar::new());

/// How long a new video waits for the old player to be gone. It is killed
/// after `QUIT_GRACE` and reaped at once, so this is only reached when it is
/// stuck (in the kernel, under heavy disk load): it is killed once more and
/// given `SLOT_LAST_WAIT`, then the new video gives up rather than wait for
/// ever with nothing on screen.
pub(super) const SLOT_WAIT: Duration = Duration::from_secs(3);
pub(super) const SLOT_LAST_WAIT: Duration = Duration::from_secs(1);

/// Waits for the player slot and takes it. False when it stayed busy (the old
/// player would not die), or the video stopped being `wanted` meanwhile: the
/// caller must not start mpv then.
pub(super) fn take_player_slot(wanted: impl Fn() -> bool) -> bool {
    take_slot_within(SLOT_WAIT, SLOT_LAST_WAIT, wanted)
}

pub(super) fn take_slot_within(first: Duration, last: Duration, wanted: impl Fn() -> bool) -> bool {
    let (slot, changed) = &PLAYER_BUSY;
    let wait = |slot: std::sync::MutexGuard<'static, Slot>, length: Duration| {
        let (slot, _) = changed
            .wait_timeout_while(slot, length, |slot| slot.busy)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slot
    };
    let mut held = wait(slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()), first);
    if held.busy {
        // What holds it may be a newer video's player: only a video still
        // wanted kills a stuck one.
        if !wanted() {
            return false;
        }
        if let Some(pid) = held.pid {
            kill_mpv(pid);
        }
        held = wait(held, last);
    }
    if held.busy {
        return false;
    }
    *held = Slot { busy: true, pid: None };
    true
}

/// Notes the mpv now holding the slot, so a stuck one can be found.
pub(super) fn slot_holder(pid: u32) {
    PLAYER_BUSY.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).pid = Some(pid);
}

/// Takes the player slot if it is free now, without waiting or killing:
/// for a spare, which must never get in a video's way.
pub(super) fn take_free_slot() -> bool {
    let mut slot = PLAYER_BUSY.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.busy {
        return false;
    }
    *slot = Slot { busy: true, pid: None };
    true
}

pub(super) fn free_player_slot() {
    let (slot, changed) = &PLAYER_BUSY;
    *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Slot::default();
    changed.notify_all();
}
