//! What the menu bar process tells the panel besides the settings: how it is going, right now.
//! Every message is one line of text.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Off,
    Starting,
    /// Nothing has been heard yet.
    Waiting,
    /// Something plays, but macOS delivers only silence.
    Blocked,
    On,
    /// This output device cannot be used.
    Refused,
    Failed,
}

const NAMES: [(Status, &str); 7] = [
    (Status::Off, "off"),
    (Status::Starting, "starting"),
    (Status::Waiting, "waiting"),
    (Status::Blocked, "blocked"),
    (Status::On, "on"),
    (Status::Refused, "refused"),
    (Status::Failed, "failed"),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Levels {
    pub peak_db: f32,
    /// 0 or negative.
    pub reduction_db: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    pub status: Status,
    /// Name of the output device; empty until one is known.
    pub output: String,
    /// The technical reason for `Refused` and `Failed`.
    pub detail: String,
    pub levels: Option<Levels>,
}

impl Live {
    pub fn status_line(&self) -> String {
        let name = NAMES.iter().find(|(s, _)| *s == self.status);
        let clean = |text: &str| text.replace(|c: char| c.is_control(), " ");
        format!(
            "status {}\t{}\t{}",
            name.expect("all listed").1,
            clean(&self.output),
            clean(&self.detail)
        )
    }

    pub fn levels_line(&self) -> String {
        match self.levels {
            None => "levels".into(),
            Some(l) => format!("levels {:.1} {:.1}", l.peak_db, l.reduction_db),
        }
    }

    /// Takes over a line made by one of the functions above and ignores all others.
    pub fn read(&mut self, line: &str) {
        if let Some(rest) = line.strip_prefix("status ") {
            let mut parts = rest.split('\t');
            let name = parts.next().unwrap_or_default();
            if let Some((status, _)) = NAMES.iter().find(|(_, n)| *n == name) {
                self.status = *status;
                self.output = parts.next().unwrap_or_default().into();
                self.detail = parts.next().unwrap_or_default().into();
            }
        } else if let Some(rest) = line.strip_prefix("levels") {
            let mut numbers = rest.split_whitespace().filter_map(|n| n.parse().ok());
            self.levels = numbers.next().zip(numbers.next()).map(|(p, r)| Levels {
                peak_db: p,
                reduction_db: r,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_survive_the_trip() {
        let mut live = Live {
            output: "Rama\u{2019}s\nAirPods".into(),
            detail: "no\tway".into(),
            levels: Some(Levels {
                peak_db: -12.5,
                reduction_db: -3.0,
            }),
            ..Live::default()
        };
        for (status, _) in NAMES {
            live.status = status;
            let mut back = Live::default();
            back.read(&live.status_line());
            back.read(&live.levels_line());
            back.read("nonsense");
            assert_eq!((back.status, back.levels), (status, live.levels));
            assert_eq!(back.output, "Rama\u{2019}s AirPods");
            assert_eq!(back.detail, "no way");
            back.read("levels");
            assert_eq!(back.levels, None);
        }
    }
}
