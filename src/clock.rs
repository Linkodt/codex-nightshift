//! A tiny clock abstraction so every scheduling decision can be tested with a
//! frozen or manually advanced time.

use chrono::{DateTime, Duration, Utc};
use std::sync::{Arc, Mutex};

pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// A clock whose value only changes when a test calls `set` or `advance`.
#[derive(Clone)]
pub struct FixedClock {
    current: Arc<Mutex<DateTime<Utc>>>,
}

impl FixedClock {
    pub fn new(t: DateTime<Utc>) -> Self {
        Self {
            current: Arc::new(Mutex::new(t)),
        }
    }

    pub fn set(&self, t: DateTime<Utc>) {
        *self.current.lock().expect("fixed clock lock") = t;
    }

    pub fn advance(&self, d: Duration) {
        let mut c = self.current.lock().expect("fixed clock lock");
        *c += d;
    }
}

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        *self.current.lock().expect("fixed clock lock")
    }
}

pub type SharedClock = Arc<dyn Clock>;

pub fn system() -> SharedClock {
    Arc::new(SystemClock)
}

pub fn fixed(t: DateTime<Utc>) -> SharedClock {
    Arc::new(FixedClock::new(t))
}
