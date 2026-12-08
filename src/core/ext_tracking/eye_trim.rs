use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::folders::config_file;

pub const MAX_DEG: f32 = 15.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EyeTrim {
    pub left_out: f32,
    pub right_out: f32,
}

impl EyeTrim {
    pub fn path() -> PathBuf {
        PathBuf::from(config_file("eyes.json", None))
    }

    pub fn load() -> Self {
        let path = Self::path();
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Self>(&bytes) {
                Ok(trim) => trim.sanitized(),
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
        let clean = |v: f32| {
            if v.is_finite() {
                v.clamp(-MAX_DEG, MAX_DEG)
            } else {
                0.0
            }
        };
        Self {
            left_out: clean(self.left_out),
            right_out: clean(self.right_out),
        }
    }

    pub fn is_zero(&self) -> bool {
        self.left_out == 0.0 && self.right_out == 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitized_clamps_and_drops_non_finite() {
        let trim = EyeTrim {
            left_out: 40.0,
            right_out: f32::NAN,
        }
        .sanitized();
        assert_eq!(trim.left_out, MAX_DEG);
        assert_eq!(trim.right_out, 0.0);
    }

    #[test]
    fn missing_fields_default_to_zero() {
        let trim: EyeTrim = serde_json::from_str(r#"{"left_out": 3.5}"#).unwrap();
        assert_eq!(trim.left_out, 3.5);
        assert_eq!(trim.right_out, 0.0);
    }
}
