//! Putting something in the trash from a details page, and taking it out
//! from Downloads > Trash: the trash's own work (mod.rs) with Jellyfin told
//! about it. Both run on a thread of their own.

use std::path::PathBuf;

use super::{Entry, Kind, Restored, Target, pick};
use crate::{
    jellyfin::{self, Session},
    requests::servers::{self, Service},
};

/// What a details page asks to put in the trash.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    /// Its Jellyfin item.
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub part: String,
    pub picture: Option<PathBuf>,
}

impl Ask {
    /// Whether `media` went in with it: itself, or an episode of the season
    /// or show.
    pub fn covers(&self, media: &jellyfin::Media) -> bool {
        let id = Some(&self.id);
        media.id == self.id
            || match self.kind {
                Kind::Show => media.series_id.as_ref() == id,
                Kind::Season => media.season_id.as_ref() == id,
                Kind::Movie | Kind::Episode => false,
            }
    }
}

fn arrs() -> (servers::Server, servers::Server) {
    let saved = servers::load();
    (saved.resolve(Service::Sonarr), saved.resolve(Service::Radarr))
}

/// Has Jellyfin drop (or, with `back`, pick up) these files now rather than
/// at its next scan. Best effort: it gets there on its own either way.
fn tell_jellyfin(session: &Session, paths: &[PathBuf], refresh: Option<&String>, back: bool) {
    let _ = jellyfin::files_changed(session, paths, back);
    if let Some(id) = refresh {
        let _ = jellyfin::refresh(session, id);
    }
}

/// A test copy leaves the libraries alone, unless told where its trash list
/// is (`MOLCAJETE_TRASH_PLACES`).
fn hands_off() -> Result<(), String> {
    if crate::dry_launch() && std::env::var_os("MOLCAJETE_TRASH_PLACES").is_none() { Err("A test copy leaves the library alone".into()) } else { Ok(()) }
}

/// Puts what `ask` names in the trash.
pub fn throw_away(session: &Session, ask: &Ask) -> Result<Entry, String> {
    put_away(session, ask, true, None).map(|(entry, _)| entry)
}

/// Puts what `ask` names in the trash, with Sonarr or Radarr left watching
/// for it (`hold` false: another version of it is on its way), and with
/// `files` when already read. The entry, and the files as read.
pub fn put_away(session: &Session, ask: &Ask, hold: bool, files: Option<jellyfin::Files>) -> Result<(Entry, jellyfin::Files), String> {
    // From the first lookup to Jellyfin told: an update's restart waits.
    let _hold = crate::update::hold();
    hands_off()?;
    let files = match files {
        Some(files) => files,
        None => jellyfin::files(session, &ask.id)?,
    };
    let (library, paths) = pick::pick(ask.kind, files.path.as_deref(), &files.versions, [&files.episodes, &files.strays], files.series_path.as_deref(), &files.libraries)?;
    let target = Target {
        kind: ask.kind,
        title: ask.title.clone(),
        part: ask.part.clone(),
        season: files.season,
        library,
        paths,
        picture: ask.picture.clone(),
        refresh: files.refresh.clone(),
        hold,
    };
    let (sonarr, radarr) = arrs();
    let entry = super::put(&target, &sonarr, &radarr)?;
    tell_jellyfin(session, &target.paths, files.refresh.as_ref(), false);
    Ok((entry, files))
}

/// Takes `entry` out of the trash, back where it was.
pub fn take_out(entry: &Entry) -> Result<Restored, String> {
    let _hold = crate::update::hold();
    hands_off()?;
    let (sonarr, radarr) = arrs();
    let restored = super::restore(entry, &sonarr, &radarr)?;
    if let Some(session) = Session::load() {
        tell_jellyfin(&session, &restored.paths, entry.refresh.as_ref(), true);
    }
    Ok(restored)
}

/// Deletes `entry` for good, now.
pub fn delete_now(entry: &Entry) -> Result<(), String> {
    hands_off()?;
    super::delete(entry)
}
