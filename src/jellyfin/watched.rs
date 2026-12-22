//! Watched or not: how much of something has been, and saying so by hand
//! (X on a tile, home/tile_menu.rs, or on a details page).

use super::*;

/// How much of something has been watched: a movie or an episode, or all
/// the episodes of a show or a season.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Seen {
    #[default]
    No,
    /// Stopped part way through, or some of its episodes watched.
    Partly,
    Yes,
}

impl Seen {
    pub(super) fn of(item: &Value) -> Seen {
        let data = &item["UserData"];
        // A show's or a season's percentage counts its watched episodes. One
        // watched before and stopped part way since is part way.
        if data["PlaybackPositionTicks"].as_u64().is_some_and(|ticks| ticks > 0) {
            Seen::Partly
        } else if data["Played"].as_bool().unwrap_or(false) {
            Seen::Yes
        } else if data["PlayedPercentage"].as_f64().is_some_and(|percent| percent > 0.) {
            Seen::Partly
        } else {
            Seen::No
        }
    }

    /// Of a season, from its episodes (each watched, or stopped part way).
    pub fn of_all(episodes: impl Iterator<Item = (bool, bool)>) -> Seen {
        let (mut any, mut all, mut none) = (false, true, true);
        for (watched, part_way) in episodes {
            any = true;
            all &= watched && !part_way;
            none &= !watched && !part_way;
        }
        match (any, all, none) {
            (false, ..) | (_, _, true) => Seen::No,
            (_, true, _) => Seen::Yes,
            _ => Seen::Partly,
        }
    }

    /// What it can be marked as from here: watched (`true`), not watched.
    pub fn marks(self) -> &'static [bool] {
        match self {
            Seen::No => &[true],
            Seen::Partly => &[true, false],
            Seen::Yes => &[false],
        }
    }

    /// What marking it so is called in a menu, and what it does. `whole` for
    /// a show or a season.
    pub fn mark_words(self, whole: bool, watched: bool) -> (&'static str, &'static str) {
        match (whole, self, watched) {
            (true, _, true) => ("Mark all as watched", "Every episode of it"),
            (true, _, false) => ("Mark all as not watched", "Every episode of it, from the start again"),
            (false, Seen::Partly, true) => ("Mark as watched", "Done with it: it leaves Continue watching"),
            (false, Seen::Partly, false) => ("Start over next time", "Forgets where it stopped: it leaves Continue watching"),
            (false, _, true) => ("Mark as watched", "As if played to the end"),
            (false, _, false) => ("Mark as not watched", "As if never played"),
        }
    }
}

/// Something to be marked watched or not.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub id: String,
    /// The show it is an episode or a season of.
    pub series: Option<String>,
    /// What to call it in a notice.
    pub name: String,
    pub watched: bool,
}

/// Marks it on the server, a show or a season with every episode in it.
/// Either way its place in it is forgotten. Call it off the interface thread.
pub fn mark(session: &Session, mark: &Mark) -> Result<()> {
    if !safe_id(&mark.id) {
        return Err(NOT_FOUND.into());
    }
    let url = format!("{}/UserPlayedItems/{}?userId={}", server(), mark.id, session.user_id);
    // A long show is many episodes to write down.
    let (limit, token) = (Some(ANSWER), authorization(Some(&session.token)));
    let sent = if mark.watched {
        agent().post(url).config().timeout_global(limit).build().header("Authorization", token).send_empty()
    } else {
        agent().delete(url).config().timeout_global(limit).build().header("Authorization", token).call()
    };
    sent.map(|_| ()).map_err(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_much_has_been_watched() {
        let seen = |data: Value| Seen::of(&json!({ "UserData": data }));
        assert_eq!(seen(json!({ "Played": false, "PlayedPercentage": 0, "PlaybackPositionTicks": 0 })), Seen::No);
        assert_eq!(seen(json!({ "Played": true, "PlayedPercentage": 100, "PlaybackPositionTicks": 0 })), Seen::Yes);
        assert_eq!(seen(json!({ "Played": false, "PlayedPercentage": 17.8, "PlaybackPositionTicks": 0 })), Seen::Partly);
        // Watched before, and now again as far as this.
        assert_eq!(seen(json!({ "Played": true, "PlayedPercentage": 13.6, "PlaybackPositionTicks": 9 })), Seen::Partly);
        assert_eq!(Seen::of(&json!({})), Seen::No);

        let all = |episodes: &[(bool, bool)]| Seen::of_all(episodes.iter().copied());
        assert_eq!(all(&[]), Seen::No);
        assert_eq!(all(&[(false, false), (false, false)]), Seen::No);
        assert_eq!(all(&[(true, false), (true, false)]), Seen::Yes);
        assert_eq!(all(&[(true, false), (false, false)]), Seen::Partly);
        assert_eq!(all(&[(false, true)]), Seen::Partly);
    }

    #[test]
    fn something_part_way_can_go_either_way() {
        assert_eq!(Seen::No.marks(), [true]);
        assert_eq!(Seen::Partly.marks(), [true, false]);
        assert_eq!(Seen::Yes.marks(), [false]);
        assert_eq!(Seen::Partly.mark_words(false, false).0, "Start over next time");
        assert_eq!(Seen::Partly.mark_words(true, false).0, "Mark all as not watched");
    }
}
