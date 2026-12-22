use crate::core::EditState;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

// The curve remaps time between authored poses. It never resamples or overwrites the keys.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum Curve {
    Original,
    Ease,
    Hold,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Span {
    pub clip: usize,
    pub from: f32,
    pub to: f32,
    pub curve: Curve,
}

impl EditState {
    pub fn validate_spans(&self) -> Result<()> {
        for s in &self.transitions {
            ensure!(
                s.from >= 0.
                    && s.from < s.to
                    && self.clips.get(s.clip).is_some_and(|c| s.to <= c.duration),
                "Invalid transition range"
            );
        }
        Ok(())
    }

    pub fn transition(&mut self, s: Span) -> Result<()> {
        ensure!(
            s.from >= 0.
                && s.from < s.to
                && self.clips.get(s.clip).is_some_and(|c| s.to <= c.duration),
            "Select a nonempty range inside the clip"
        );
        let mut next = Vec::new();
        for &old in &self.transitions {
            if old.clip != s.clip || old.to <= s.from || old.from >= s.to {
                next.push(old);
                continue;
            }
            if old.from < s.from {
                next.push(Span { to: s.from, ..old });
            }
            if old.to > s.to {
                next.push(Span { from: s.to, ..old });
            }
        }
        if s.curve != Curve::Original {
            next.push(s);
        }
        self.transitions = next;
        Ok(())
    }

    pub fn sample_time(&self, clip: Option<usize>, time: f32) -> f32 {
        let Some(s) = self
            .transitions
            .iter()
            .find(|s| Some(s.clip) == clip && time > s.from && time < s.to)
        else {
            return time;
        };
        let mut lo = s.from;
        let mut hi = s.to;
        // All channels share the same clock, including IK goals and procedural controls.
        fn bracket<T>(keys: &[T], time: f32, lo: &mut f32, hi: &mut f32, key: impl Fn(&T) -> f32) {
            let i = keys.partition_point(|k| key(k) <= time);
            if i > 0 {
                *lo = lo.max(key(&keys[i - 1]));
            }
            if let Some(k) = keys.get(i) {
                *hi = hi.min(key(k));
            }
        }
        for track in &self.clips[s.clip].tracks {
            bracket(&track.times, time, &mut lo, &mut hi, |t| *t);
        }
        for c in &self.chains {
            if let Some(keys) = c.keys.get(&s.clip) {
                bracket(keys, time, &mut lo, &mut hi, |k| k.time_seconds);
            }
        }
        for c in &self.appendages {
            if let Some(keys) = c.keys.get(&s.clip) {
                bracket(keys, time, &mut lo, &mut hi, |k| k.time_seconds);
            }
        }
        if (hi - time).abs() <= crate::keys::TIME_EPSILON {
            return hi;
        }
        if (time - lo).abs() <= crate::keys::TIME_EPSILON {
            return lo;
        }
        let u = (time - lo) / (hi - lo);
        match s.curve {
            Curve::Original => time,
            Curve::Hold => lo,
            Curve::Ease => lo + (hi - lo) * u * u * (3. - 2. * u),
        }
    }
}
