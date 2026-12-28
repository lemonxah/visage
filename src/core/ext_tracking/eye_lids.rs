use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::core::folders::config_file;

pub const MAX_OPEN: f32 = 0.4;
pub const MIN_SPAN: f32 = 0.15;
const UNCALIBRATED_GAIN: f32 = 1.5;
const CLOSE_MARGIN: f32 = 0.95;
const WRONG_EYE_MARGIN: f32 = 0.1;
const MIN_SAMPLES: usize = 10;
const SETTLE: Duration = Duration::from_millis(1500);
const STEP: Duration = Duration::from_millis(3500);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LidRange {
    pub open: f32,
    pub closed: f32,
}

impl Default for LidRange {
    fn default() -> Self {
        Self {
            open: 0.0,
            closed: 1.0,
        }
    }
}

impl LidRange {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn apply(&self, value: f32) -> f32 {
        if self.is_default() || !value.is_finite() {
            return value;
        }
        ((value - self.open) / (self.closed - self.open).max(MIN_SPAN)).clamp(0.0, 1.0)
    }

    pub fn eyelid_gain(&self) -> f32 {
        if self.is_default() {
            UNCALIBRATED_GAIN
        } else {
            1.0
        }
    }

    pub fn sanitized(self) -> Self {
        if !self.open.is_finite() || !self.closed.is_finite() {
            return Self::default();
        }
        let open = self.open.clamp(0.0, MAX_OPEN);
        Self {
            open,
            closed: self.closed.clamp(open + MIN_SPAN, 1.0),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LidCalibration {
    pub left: LidRange,
    pub right: LidRange,
}

impl LidCalibration {
    pub fn path() -> PathBuf {
        PathBuf::from(config_file("eyelids.json", None))
    }

    pub fn load() -> Self {
        let path = Self::path();
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Self>(&bytes) {
                Ok(lids) => lids.sanitized(),
                Err(e) => {
                    log::warn!("Ignoring {}: {e}", path.display());
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> anyhow::Result<PathBuf> {
        let path = Self::path();
        std::fs::write(&path, serde_json::to_vec_pretty(self)?)?;
        Ok(path)
    }

    pub fn sanitized(self) -> Self {
        Self {
            left: self.left.sanitized(),
            right: self.right.sanitized(),
        }
    }

    pub fn is_default(&self) -> bool {
        self.left.is_default() && self.right.is_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LidCommand {
    Start,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LidStep {
    Open,
    WinkLeft,
    WinkRight,
}

impl LidStep {
    pub fn prompt(self) -> &'static str {
        match self {
            Self::Open => "Keep both eyes open and relaxed",
            Self::WinkLeft => "Close your LEFT eye and hold",
            Self::WinkRight => "Close your RIGHT eye and hold",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LidStatus {
    pub raw: [f32; 2],
    pub step: Option<(LidStep, f32)>,
    pub result: Option<Result<String, String>>,
}

pub struct LidCalibrator {
    step: LidStep,
    started: Instant,
    samples: [Vec<f32>; 2],
    lids: LidCalibration,
}

impl LidCalibrator {
    pub fn new(now: Instant) -> Self {
        Self {
            step: LidStep::Open,
            started: now,
            samples: Default::default(),
            lids: LidCalibration::default(),
        }
    }

    pub fn progress(&self, now: Instant) -> (LidStep, f32) {
        let left = STEP.saturating_sub(now.saturating_duration_since(self.started));
        (self.step, left.as_secs_f32())
    }

    pub fn observe(
        &mut self,
        raw: Option<[f32; 2]>,
        now: Instant,
    ) -> Option<Result<LidCalibration, String>> {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed < STEP {
            if elapsed >= SETTLE {
                if let Some(raw) = raw.filter(|raw| raw.iter().all(|v| v.is_finite())) {
                    for (samples, value) in self.samples.iter_mut().zip(raw) {
                        samples.push(value);
                    }
                }
            }
            return None;
        }
        match self.finish_step() {
            Ok(Some(next)) => {
                self.step = next;
                self.started = now;
                self.samples = Default::default();
                None
            }
            Ok(None) => Some(Ok(self.lids)),
            Err(e) => Some(Err(e)),
        }
    }

    fn finish_step(&mut self) -> Result<Option<LidStep>, String> {
        if self.samples[0].len() < MIN_SAMPLES {
            return Err("No eye data received. Is face tracking running?".into());
        }
        let [left, right] = &mut self.samples;
        let (left, right) = (median(left), median(right));
        match self.step {
            LidStep::Open => {
                if left.max(right) > MAX_OPEN {
                    return Err(format!(
                        "Your eyes read as closed while open (left {left:.2}, right {right:.2})."
                    ));
                }
                self.lids.left.open = left.max(0.0);
                self.lids.right.open = right.max(0.0);
                Ok(Some(LidStep::WinkLeft))
            }
            LidStep::WinkLeft => {
                self.lids.left = wink("left", self.lids.left.open, left, right)?;
                Ok(Some(LidStep::WinkRight))
            }
            LidStep::WinkRight => {
                self.lids.right = wink("right", self.lids.right.open, right, left)?;
                Ok(None)
            }
        }
    }
}

fn wink(name: &str, open: f32, closed: f32, other: f32) -> Result<LidRange, String> {
    if other > closed + WRONG_EYE_MARGIN {
        return Err(format!(
            "The other eye closed instead of the {name} one ({other:.2} vs {closed:.2})."
        ));
    }
    let span = (closed - open) * CLOSE_MARGIN;
    if span < MIN_SPAN {
        return Err(format!(
            "The {name} eye barely moved ({open:.2} open, {closed:.2} closed)."
        ));
    }
    Ok(LidRange {
        open,
        closed: open + span,
    }
    .sanitized())
}

fn median(values: &mut [f32]) -> f32 {
    values.sort_by(f32::total_cmp);
    values[values.len() / 2]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(
        mut sample: impl FnMut(LidStep) -> Option<[f32; 2]>,
    ) -> (Result<LidCalibration, String>, Duration) {
        let start = Instant::now();
        let mut calibrator = LidCalibrator::new(start);
        for tick in 0..2000u64 {
            let elapsed = Duration::from_millis(tick * 16);
            let raw = sample(calibrator.step);
            if let Some(result) = calibrator.observe(raw, start + elapsed) {
                return (result, elapsed);
            }
        }
        panic!("calibration never finished");
    }

    fn winks(step: LidStep) -> Option<[f32; 2]> {
        Some(match step {
            LidStep::Open => [0.05, 0.08],
            LidStep::WinkLeft => [0.68, 0.2],
            LidStep::WinkRight => [0.15, 0.72],
        })
    }

    #[test]
    fn winks_reach_fully_closed_after_calibration() {
        let (result, elapsed) = run(winks);
        let lids = result.unwrap();
        assert_eq!(lids.left.apply(0.68), 1.0);
        assert_eq!(lids.right.apply(0.72), 1.0);
        assert_eq!(lids.left.apply(0.05), 0.0);
        assert_eq!(lids.right.apply(0.08), 0.0);
        assert!(lids.left.apply(0.35) < 0.6);
        assert_eq!(lids, lids.sanitized());
        assert!(elapsed >= STEP * 3);
    }

    #[test]
    fn reaction_time_is_ignored() {
        let mut count = 0;
        let mut last = LidStep::Open;
        let (result, _) = run(|step| {
            if step != last {
                last = step;
                count = 0;
            }
            count += 1;
            if count < 80 {
                winks(LidStep::Open)
            } else {
                winks(step)
            }
        });
        assert_eq!(result.unwrap(), run(winks).0.unwrap());
    }

    #[test]
    fn bad_runs_are_rejected() {
        assert!(run(|_| None).0.unwrap_err().contains("No eye data"));
        assert!(run(|_| Some([0.1, 0.1]))
            .0
            .unwrap_err()
            .contains("barely moved"));
        assert!(run(|_| Some([0.9, 0.9]))
            .0
            .unwrap_err()
            .contains("read as closed"));
        let swapped = run(|step| winks(step).map(|[l, r]| [r, l])).0;
        assert!(swapped.unwrap_err().contains("other eye"));
    }

    #[test]
    fn default_range_leaves_values_alone() {
        let range = LidRange::default();
        assert_eq!(range.apply(0.68), 0.68);
        assert_eq!(range.eyelid_gain(), UNCALIBRATED_GAIN);
    }

    #[test]
    fn sanitized_keeps_a_usable_span() {
        let range = LidRange {
            open: 0.9,
            closed: 0.1,
        }
        .sanitized();
        assert_eq!(range.open, MAX_OPEN);
        assert!((range.closed - MAX_OPEN - MIN_SPAN).abs() < 1e-6);
        let broken = LidRange {
            open: f32::NAN,
            closed: 0.7,
        };
        assert!(broken.sanitized().is_default());
        assert!(LidRange::default().sanitized().is_default());
    }
}
