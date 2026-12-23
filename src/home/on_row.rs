//! Which apps are on the Home row, and in what order. It has some by itself
//! (library.rs); X on one that is not open, there or on the All apps page,
//! has a menu (tile_menu.rs) to put it first, take it off or put it on. What
//! was chosen is kept with the other settings (settings/prefs.rs).

use serde::{Deserialize, Serialize};

use super::*;

/// What was changed about the row, by the app ids of the apps' windows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chosen {
    /// Put first, the last one put there before the others.
    first: Vec<String>,
    /// Put on: after the ones that are there by themselves.
    on: Vec<String>,
    /// Taken off.
    off: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Change {
    First,
    On,
    Off,
}

impl Chosen {
    fn change(&mut self, id: &str, change: Change) {
        let mut lists = [&mut self.first, &mut self.on, &mut self.off];
        match change {
            Change::First => lists[0].retain(|other| other != id),
            Change::On | Change::Off => lists.iter_mut().for_each(|list| list.retain(|other| other != id)),
        }
        match change {
            Change::First => self.first.insert(0, id.into()),
            Change::On => self.on.push(id.into()),
            Change::Off => self.off.push(id.into()),
        }
    }

    /// The row's apps: `own`, which it has by itself, changed as chosen.
    /// `all` is every app there is, for the ones put on.
    pub fn row(&self, own: Vec<Item>, all: impl Fn() -> Vec<Item>) -> Vec<Item> {
        let is_in = |list: &[String], item: &Item| id_of(item).is_some_and(|id| list.contains(id));
        let (mut others, mut row): (Vec<Item>, Vec<Item>) = own.into_iter().partition(|item| is_in(&self.off, item) || is_in(&self.on, item));
        // One put first stays, though the row would not have it any more by
        // itself: it only has the first few of what is installed.
        let kept = self.first.iter().filter(|id| !self.on.contains(id));
        let put: Vec<&String> = self.on.iter().chain(kept).filter(|id| !row.iter().any(|item| id_of(item) == Some(id))).collect();
        if !put.is_empty() {
            others.extend(all());
            row.extend(put.into_iter().filter_map(|id| others.iter().find(|item| id_of(item) == Some(id)).cloned()));
        }
        row.sort_by_key(|item| self.first.iter().position(|id| id_of(item) == Some(id)).unwrap_or(usize::MAX));
        row
    }
}

/// What an app is remembered by here; None for the tiles that are not apps
/// (All apps, Settings...), which stay where they are.
fn id_of(item: &Item) -> Option<&String> {
    let app = !item.is_running_game && item.media.is_none() && item.game.is_none();
    item.window.as_ref().filter(|_| app).map(|find| &find.app_id)
}

impl Home {
    /// Where the row's apps are: after what is open, up to All apps.
    fn row_apps(&self) -> std::ops::Range<usize> {
        let items = &self.shelves[0].items;
        let from = items.iter().take_while(|item| item.is_running_game).count();
        from..items.iter().position(|item| item.opens_apps).unwrap_or(from).max(from)
    }

    /// What X's menu has for `item`, an app that is not open; none for a
    /// tile that is no app.
    pub(super) fn row_changes(&self, item: &Item) -> Vec<Change> {
        let Some(id) = id_of(item) else { return Vec::new() };
        let apps = &self.shelves[0].items[self.row_apps()];
        match apps.iter().position(|item| id_of(item) == Some(id)) {
            None => vec![Change::On],
            Some(0) => vec![Change::Off],
            Some(_) => vec![Change::First, Change::Off],
        }
    }

    /// Changes the row, now and from now on.
    pub(super) fn change_row(&mut self, item: Item, change: Change) {
        let Some(id) = id_of(&item).cloned() else { return };
        crate::settings::prefs::save_row(|chosen| chosen.change(&id, change));
        let apps = self.row_apps();
        let focused = self.shelves[0].items.get(self.item[0]).map(|item| item.title.clone());
        let items = &mut self.shelves[0].items;
        let at = items[apps.clone()].iter().position(|item| id_of(item) == Some(&id)).map(|at| at + apps.start);
        // The row's own tile where it has one: Steam's has a game's picture.
        let tile = at.map(|at| items.remove(at)).unwrap_or(item);
        let title = tile.title.clone();
        match change {
            Change::First => items.insert(apps.start, tile),
            Change::On => items.insert(if at.is_some() { apps.end - 1 } else { apps.end }, tile),
            Change::Off => {}
        }
        // The ones after it close up, rather than jump.
        if let (Some(at), Change::Off) = (at, change) {
            self.ribbon.remove(0, at, Instant::now());
        }
        let items = &self.shelves[0].items;
        self.item[0] = focused.and_then(|title| items.iter().position(|item| item.title == title)).unwrap_or(self.item[0]).min(items.len() - 1);
        let said = match change {
            Change::First => "First on the Home row",
            Change::On => "On the Home row",
            Change::Off => "Off the Home row",
        };
        // One that is open has a tile of its own while the row has none.
        self.place_running_games(self.search_in_front());
        self.notify(said, title, LAVENDER);
        self.want_hero();
        self.want_logos();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str) -> Item {
        Item { title: id.to_uppercase(), window: Some(windows::Match::app(id)), ..library::settings_tile() }
    }

    fn row(chosen: &Chosen) -> Vec<String> {
        let own = ["steam", "youtube", "discord"].map(app).to_vec();
        let all = || ["blender", "discord", "steam", "vlc", "youtube"].map(app).to_vec();
        chosen.row(own, all).iter().map(|item| id_of(item).unwrap().clone()).collect()
    }

    #[test]
    fn the_row_is_as_it_was_chosen() {
        let mut chosen = Chosen::default();
        assert_eq!(row(&chosen), ["steam", "youtube", "discord"]);
        chosen.change("discord", Change::First);
        chosen.change("blender", Change::On);
        assert_eq!(row(&chosen), ["discord", "steam", "youtube", "blender"]);
        chosen.change("blender", Change::First);
        chosen.change("steam", Change::Off);
        assert_eq!(row(&chosen), ["blender", "discord", "youtube"]);
        // Back on: at the end, and not first any more.
        chosen.change("discord", Change::Off);
        chosen.change("discord", Change::On);
        chosen.change("steam", Change::On);
        assert_eq!(row(&chosen), ["blender", "youtube", "discord", "steam"]);
        // The row would not have it by itself any more, but it was put first.
        chosen.change("vlc", Change::First);
        assert_eq!(row(&chosen), ["vlc", "blender", "youtube", "discord", "steam"]);
        chosen.change("vlc", Change::Off);
        // One that is not installed any more is left out, but kept.
        chosen.change("gone", Change::On);
        assert_eq!(row(&chosen), ["blender", "youtube", "discord", "steam"]);
        let kept: Chosen = serde_json::from_str(&serde_json::to_string(&chosen).unwrap()).unwrap();
        assert_eq!(kept, chosen);
    }

    #[test]
    fn everything_can_be_taken_off() {
        let mut chosen = Chosen::default();
        ["steam", "youtube", "discord"].iter().for_each(|id| chosen.change(id, Change::Off));
        assert!(row(&chosen).is_empty());
    }
}
