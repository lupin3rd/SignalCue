//! Rule transforms applied to the outgoing payload, after the optional bridge.
//!
//! Kept deliberately small (SPEC §3, RF-15): address rewrite, value scaling,
//! throttling and drop. Anything more expressive belongs in a scripting layer
//! that is explicitly out of scope for v0.2.

use crate::config::TransformConfig;
use crate::message::{OscArg, Payload};
use crate::template::expand;

#[derive(Debug, Clone, Default)]
pub struct Transform {
    pub address: Option<String>,
    pub scale: Option<Scale>,
    pub throttle_ms: Option<u32>,
    pub drop: bool,
}

#[derive(Debug, Clone)]
pub struct Scale {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub arg: Option<usize>,
    pub clamp: bool,
}

impl Transform {
    pub fn from_config(config: &TransformConfig) -> Option<Self> {
        let transform = Self {
            address: config
                .address
                .as_ref()
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty()),
            scale: config.scale.as_ref().map(|s| Scale {
                from: (s.from[0], s.from[1]),
                to: (s.to[0], s.to[1]),
                arg: s.arg,
                clamp: s.clamp,
            }),
            throttle_ms: config.throttle_ms.filter(|ms| *ms > 0),
            drop: config.drop,
        };
        if transform.address.is_none()
            && transform.scale.is_none()
            && transform.throttle_ms.is_none()
            && !transform.drop
        {
            None
        } else {
            Some(transform)
        }
    }

    /// True when the transform can alter the payload (throttle and drop act on
    /// the event flow, not on the payload).
    pub fn changes_payload(&self) -> bool {
        self.address.is_some() || self.scale.is_some()
    }

    pub fn apply(&self, payload: &Payload) -> Payload {
        let mut out = payload.clone();

        if let Some(template) = &self.address
            && let Payload::Osc { addr, args } = &out
        {
            // Keys are owned here and borrowed by `vars`, so no allocation
            // is leaked and no per-event `leak()` is needed.
            let keys: Vec<String> = (0..args.len()).map(|i| i.to_string()).collect();
            let values: Vec<String> = args.iter().map(OscArg::display).collect();
            let mut vars: Vec<(&str, String)> = vec![("addr", addr.clone())];
            for (key, value) in keys.iter().zip(values) {
                vars.push((key.as_str(), value));
            }
            let new_addr = expand(template, &vars);
            if let Payload::Osc { addr, .. } = &mut out {
                *addr = new_addr;
            }
        }

        if let Some(scale) = &self.scale
            && let Payload::Osc { args, .. } = &mut out
        {
            match scale.arg {
                Some(index) => {
                    if let Some(arg) = args.get_mut(index) {
                        *arg = scale.apply_to(arg);
                    }
                }
                None => {
                    for arg in args.iter_mut() {
                        *arg = scale.apply_to(arg);
                    }
                }
            }
        }

        out
    }
}

impl Scale {
    fn apply_to(&self, arg: &OscArg) -> OscArg {
        let Some(value) = numeric(arg) else {
            return arg.clone();
        };
        let span = self.from.1 - self.from.0;
        if span.abs() < f32::EPSILON {
            return OscArg::Float(self.to.0);
        }
        let normalized = (value - self.from.0) / span;
        let mut mapped = self.to.0 + normalized * (self.to.1 - self.to.0);
        if self.clamp {
            let (lo, hi) = if self.to.0 <= self.to.1 {
                (self.to.0, self.to.1)
            } else {
                (self.to.1, self.to.0)
            };
            mapped = mapped.clamp(lo, hi);
        }
        OscArg::Float(mapped)
    }
}

fn numeric(arg: &OscArg) -> Option<f32> {
    match arg {
        OscArg::Int(v) => Some(*v as f32),
        OscArg::Long(v) => Some(*v as f32),
        OscArg::Float(v) => Some(*v),
        OscArg::Double(v) => Some(*v as f32),
        OscArg::Bool(v) => Some(if *v { 1.0 } else { 0.0 }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn osc(addr: &str, args: Vec<OscArg>) -> Payload {
        Payload::Osc {
            addr: addr.to_string(),
            args,
        }
    }

    #[test]
    fn empty_config_is_none() {
        assert!(Transform::from_config(&TransformConfig::default()).is_none());
    }

    #[test]
    fn rewrite_uses_the_original_address_and_args() {
        let transform = Transform {
            address: Some("/it/{1}/from/{addr}".to_string()),
            ..Default::default()
        };
        let payload = osc("/old", vec![OscArg::Int(7), OscArg::Float(0.5)]);
        match transform.apply(&payload) {
            Payload::Osc { addr, .. } => assert_eq!(addr, "/it/0.5000/from//old"),
            _ => panic!("atteso OSC"),
        }
    }

    #[test]
    fn scale_maps_a_single_argument() {
        let transform = Transform {
            scale: Some(Scale {
                from: (0.0, 1.0),
                to: (0.0, 127.0),
                arg: Some(0),
                clamp: true,
            }),
            ..Default::default()
        };
        match transform.apply(&osc("/x", vec![OscArg::Float(0.5), OscArg::Int(3)])) {
            Payload::Osc { args, .. } => {
                assert_eq!(args[0], OscArg::Float(63.5));
                assert_eq!(args[1], OscArg::Int(3));
            }
            _ => panic!("atteso OSC"),
        }
    }

    #[test]
    fn clamp_prevents_out_of_range_values() {
        let transform = Transform {
            scale: Some(Scale {
                from: (0.0, 1.0),
                to: (0.0, 10.0),
                arg: None,
                clamp: true,
            }),
            ..Default::default()
        };
        match transform.apply(&osc("/x", vec![OscArg::Float(2.0)])) {
            Payload::Osc { args, .. } => assert_eq!(args[0], OscArg::Float(10.0)),
            _ => panic!("atteso OSC"),
        }
    }

    #[test]
    fn degenerate_source_range_does_not_divide_by_zero() {
        let transform = Transform {
            scale: Some(Scale {
                from: (1.0, 1.0),
                to: (5.0, 6.0),
                arg: None,
                clamp: false,
            }),
            ..Default::default()
        };
        match transform.apply(&osc("/x", vec![OscArg::Int(4)])) {
            Payload::Osc { args, .. } => assert_eq!(args[0], OscArg::Float(5.0)),
            _ => panic!("atteso OSC"),
        }
    }

    #[test]
    fn non_numeric_arguments_are_left_alone() {
        let transform = Transform {
            scale: Some(Scale {
                from: (0.0, 1.0),
                to: (0.0, 1.0),
                arg: None,
                clamp: true,
            }),
            ..Default::default()
        };
        match transform.apply(&osc("/x", vec![OscArg::Str("ciao".into())])) {
            Payload::Osc { args, .. } => assert_eq!(args[0], OscArg::Str("ciao".into())),
            _ => panic!("atteso OSC"),
        }
    }

    #[test]
    fn midi_payloads_pass_through_untouched() {
        let transform = Transform {
            address: Some("/x".to_string()),
            scale: Some(Scale {
                from: (0.0, 1.0),
                to: (0.0, 1.0),
                arg: None,
                clamp: true,
            }),
            ..Default::default()
        };
        let midi = Payload::Midi1 {
            bytes: vec![0x90, 60, 100],
        };
        assert_eq!(transform.apply(&midi), midi);
    }
}
