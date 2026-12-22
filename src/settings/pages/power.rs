//! Power: the battery and its charge limit, the performance mode, sleep,
//! restart and turn off.

use super::super::*;

impl Settings {
    pub(in crate::settings) fn power_rows(&self) -> Vec<Row> {
        let Some(power) = &self.state.power else { return Self::reading("the power") };
        let mut rows = Vec::new();
        // The charge limit sits in under the battery, when there is one to show.
        let under_battery = |row: Row| if power.battery.is_some() { row.inner() } else { row };
        if let Some(battery) = &power.battery {
            let percent = (battery.charge * 100.).round() as u32;
            let icon = Icon::battery(percent, battery.status == "Charging");
            rows.push(Row::new(Key::Battery, "Battery", Kind::Info(power::battery_words(battery, power.plugged_in))).icon(icon));
        }
        // Without permission to change them, the limit and the mode are just
        // shown. Either way the row says when the battery is not keeping to it.
        if let Some(limit) = power.charge_limit {
            let (value, problem) = power::limit_words(limit, power.battery.as_ref());
            let row = if power.charge_limit_file.is_none() {
                Row::new(Key::ChargeLimit, "Stops charging at", Kind::Info(value.clone())).sub("Set in the system's configuration")
            } else {
                let limits = power::limit_choices(limit);
                let options: Vec<String> = limits.iter().map(|limit| format!("{limit}%")).collect();
                let at = limits.iter().position(|option| *option == limit).unwrap_or_default();
                Row::new(Key::ChargeLimit, "Stop charging at", Kind::Choose { options, at }).sub("Lower is kinder to a battery that never leaves")
            };
            // A chooser shows the chosen limit, so a limit that is not
            // working says so in the small print.
            let chooser = matches!(row.kind, Kind::Choose { .. });
            let row = match problem {
                Some(problem) if chooser && value == "Not working" => row.sub(format!("Not working. {problem}")),
                Some(problem) => row.sub(problem),
                None => row,
            };
            rows.push(under_battery(row.icon(Icon::Plug)));
        } else if power.battery.is_some() {
            rows.push(under_battery(
                Row::new(Key::ChargeLimit, "Charge limit", Kind::Info("Not available".into()))
                    .sub("The battery's driver doesn't offer one")
                    .icon(Icon::Plug),
            ));
        }
        if let Some(mode) = &power.performance
            && power.performance_modes.is_empty()
        {
            rows.push(
                Row::new(Key::Performance, "Performance", Kind::Info(power::performance_words(mode)))
                    .sub("Set in the system's configuration")
                    .icon(Icon::Gauge),
            );
        }
        if let Some(mode) = &power.performance
            && !power.performance_modes.is_empty()
        {
            let options: Vec<String> = power.performance_modes.iter().map(|mode| power::performance_words(mode)).collect();
            let at = power.performance_modes.iter().position(|option| option == mode).unwrap_or(0);
            rows.push(Row::new(Key::Performance, "Performance", Kind::Choose { options, at }).sub("Fans and speed").icon(Icon::Gauge));
        }
        if !rows.is_empty() {
            rows.push(Row::new(Key::Heading("Turn off"), "Sleep, restart and turn off", Kind::Heading));
        }
        let sleeps = !matches!(power.can_sleep.as_str(), "no" | "na");
        rows.push(
            if sleeps {
                Row::new(Key::Sleep, "Sleep now", Kind::Action).sub("Any button wakes it")
            } else {
                Row::new(Key::Sleep, "Sleep", Kind::Info("Off".into())).sub("Turned off in this machine's configuration")
            }
            .icon(Icon::Moon),
        );
        rows.push(Row::new(Key::Restart, "Restart", Kind::Action).icon(Icon::Restart));
        rows.push(Row::new(Key::TurnOff, "Turn off", Kind::Action).icon(Icon::Power));
        rows.push(Row::new(Key::RestartHome, "Restart the home screen", Kind::Action).sub("Games and apps keep running").icon(Icon::House));
        if sleeps || crate::tv::paired() {
            let choices = crate::home::rest::LEFT_CHOICES;
            let options = choices.iter().map(|minutes| left_words(*minutes)).collect();
            let at = choices.iter().position(|minutes| *minutes == crate::home::rest::left_alone()).unwrap_or(0);
            rows.push(
                Row::new(Key::LeftAlone, "With nobody here", Kind::Choose { options, at })
                    .sub(if sleeps { "With nothing playing, it goes to sleep" } else { "With nothing playing, the TV goes off, whatever it shows" })
                    .icon(if sleeps { Icon::Moon } else { Icon::Tv }),
            );
        }
        rows
    }
}

/// What a choice of `rest::LEFT_CHOICES` does, in words.
fn left_words(minutes: u32) -> String {
    match minutes / 60 {
        0 => "Stay on".into(),
        1 => "Off after an hour".into(),
        hours => format!("Off after {hours} hours"),
    }
}
