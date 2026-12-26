//! An episode in the queue. The names are those of the C# app, which wrote states as numbers.

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Deserializer, Serialize};

use crate::catalog::Episode;
use crate::downloads::Step;
use crate::moment;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Item {
    pub id: String,
    pub episode: Episode,
    #[serde(rename = "downloadProgress")]
    pub progress: Progress,
    #[serde(with = "moment")]
    pub added_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Progress {
    pub state: State,
    pub percent: f64,
    /// Shown to the user, also as the reason why nothing happens.
    pub doing: String,
    #[serde(rename = "downloadSpeedBytes")]
    pub bytes_per_second: u64,
    #[serde(rename = "time")]
    pub seconds_left: f64,
    #[serde(
        rename = "retryAtUtc",
        with = "moment::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub retry_at: Option<DateTime<Utc>>,
    #[serde(rename = "retryAttemptCount")]
    pub retries: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum State {
    #[default]
    Queued,
    Downloading,
    Processing,
    Done,
    Error,
    Paused,
    Cancelled,
}

impl<'de> Deserialize<'de> for State {
    fn deserialize<D: Deserializer<'de>>(source: D) -> Result<Self, D::Error> {
        const ALL: [State; 7] = [
            State::Queued,
            State::Downloading,
            State::Processing,
            State::Done,
            State::Error,
            State::Paused,
            State::Cancelled,
        ];
        // The reader of state files hands over numbers as text.
        let given = String::deserialize(source)?;
        let is_given = |position: usize, state: &State| match given.parse::<usize>() {
            Ok(number) => number == position,
            Err(_) => given.eq_ignore_ascii_case(&format!("{state:?}")),
        };
        let mut states = ALL.into_iter().enumerate();
        let found = states.find(|(position, state)| is_given(*position, state));
        found
            .map(|(_, state)| state)
            .ok_or_else(|| serde::de::Error::custom(format!("{given} is not a state")))
    }
}

impl State {
    pub fn is_running(self) -> bool {
        matches!(self, State::Downloading | State::Processing)
    }

    /// The attempt is over. The episode may be added again.
    pub fn is_over(self) -> bool {
        matches!(self, State::Done | State::Error | State::Cancelled)
    }
}

impl Progress {
    pub fn is(state: State, doing: impl Into<String>) -> Self {
        Self {
            state,
            doing: doing.into(),
            ..Self::default()
        }
    }

    pub fn waits_for_retry(&self) -> bool {
        self.retry_at.is_some_and(|at| at > Utc::now())
    }

    /// The queue may start the download on its own. A paused one only continues when the user
    /// says so.
    pub fn may_start(&self) -> bool {
        self.state == State::Queued && !self.waits_for_retry()
    }

    pub fn advance(&mut self, step: Step) {
        self.percent = step.percent;
        self.doing = step.doing;
        self.bytes_per_second = step.bytes_per_second;
        self.seconds_left = step.seconds_left;
    }

    pub fn retry_in(&mut self, delay: TimeDelta, reason: &str) {
        *self = Self {
            retry_at: Some(Utc::now() + delay),
            retries: self.retries + 1,
            ..Self::is(State::Queued, format!("Error: {reason}"))
        };
    }
}
