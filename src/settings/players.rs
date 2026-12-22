//! Whatever plays something on this machine and can be told to stop: Chrome
//! (YouTube, the streaming apps, the browser) and most players put
//! themselves on the session bus for the play and pause keys of a keyboard
//! (MPRIS). The home screen's own videos are not among them.

use std::time::Duration;

use super::run;

const PLAYERS: &str = "org.mpris.MediaPlayer2.";
/// One that has hung is not waited for.
const LIMIT: Duration = Duration::from_secs(5);

/// The players in what `busctl list` printed: a name a line, then who has it.
fn players(list: &str) -> Vec<&str> {
    list.lines().filter_map(|line| line.split_whitespace().next()).filter(|name| name.starts_with(PLAYERS)).collect()
}

/// Pauses them all. One that is paused stays so.
pub fn pause_all() {
    // Without a session bus there are none.
    let Ok(list) = run::read("busctl", &["--user", "--no-legend", "--no-pager", "--acquired", "list"]) else { return };
    for name in players(&list) {
        let asked = ["--user", "call", name, "/org/mpris/MediaPlayer2", "org.mpris.MediaPlayer2.Player", "Pause"];
        if let Err(error) = run::change_within("busctl", &asked, LIMIT) {
            eprintln!("molcajete: could not pause {name}: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn players_are_found_among_the_rest_of_the_bus() {
        let list = "org.freedesktop.systemd1               2104 systemd  shlok :1.1   user@1000.service -       -\n\
                    org.mpris.MediaPlayer2.chromium.instance4711 4711 chrome shlok :1.93 user@1000.service -       -\n\
                    :1.93                                  4711 chrome   shlok :1.93  user@1000.service -       -\n\
                    org.mpris.MediaPlayer2.spotify         5120 spotify  shlok :1.99  user@1000.service -       -\n\n";
        assert_eq!(super::players(list), ["org.mpris.MediaPlayer2.chromium.instance4711", "org.mpris.MediaPlayer2.spotify"]);
        assert!(super::players("").is_empty());
    }
}
