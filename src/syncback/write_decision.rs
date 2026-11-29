use rbx_dom_weak::types::Variant;

use crate::variant_eq::variant_eq_exact;

/// Compares optional native values exactly for persistence, with signed zeros
/// and all NaNs equal.
pub fn same_value(a: Option<&Variant>, b: Option<&Variant>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => variant_eq_exact(a, b),
        (None, None) => true,
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyWriteDecision {
    Persist,
    AlreadySynchronized,
    RestoreFilesystem,
}

pub fn decide_property_write(
    baseline: Option<&Variant>,
    filesystem: Option<&Variant>,
    studio: Option<&Variant>,
) -> PropertyWriteDecision {
    if same_value(filesystem, studio) {
        PropertyWriteDecision::AlreadySynchronized
    } else if same_value(baseline, filesystem) {
        PropertyWriteDecision::Persist
    } else {
        PropertyWriteDecision::RestoreFilesystem
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_presence_and_change_combination_preserves_filesystem_authority() {
        let a = Variant::String("a".into());
        let b = Variant::String("b".into());
        let c = Variant::String("c".into());
        for baseline in [None, Some(&a)] {
            for filesystem in [None, Some(&a), Some(&b)] {
                for studio in [None, Some(&a), Some(&c)] {
                    let expected = if same_value(filesystem, studio) {
                        PropertyWriteDecision::AlreadySynchronized
                    } else if same_value(baseline, filesystem) {
                        PropertyWriteDecision::Persist
                    } else {
                        PropertyWriteDecision::RestoreFilesystem
                    };
                    assert_eq!(
                        decide_property_write(baseline, filesystem, studio),
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn persistence_exact_values_distinguish_adjacent_numbers_and_defaults() {
        for (old, new) in [
            (
                Variant::Float32(5.0),
                Variant::Float32(f32::from_bits(5.0_f32.to_bits() + 1)),
            ),
            (
                Variant::Float64(5.0),
                Variant::Float64(f64::from_bits(5.0_f64.to_bits() + 1)),
            ),
            (Variant::Float32(0.0), Variant::Float32(f32::from_bits(1))),
            (Variant::Float64(0.0), Variant::Float64(f64::from_bits(1))),
        ] {
            assert!(!same_value(Some(&old), Some(&new)));
            assert_eq!(
                decide_property_write(Some(&old), Some(&old), Some(&new)),
                PropertyWriteDecision::Persist
            );
            assert_eq!(
                decide_property_write(Some(&old), Some(&new), Some(&old)),
                PropertyWriteDecision::RestoreFilesystem
            );
            assert_eq!(
                decide_property_write(Some(&old), Some(&new), Some(&new)),
                PropertyWriteDecision::AlreadySynchronized
            );
        }
    }

    #[test]
    fn persistence_exact_values_keep_nan_infinity_and_signed_zero_idempotent() {
        for (old, new) in [
            (Variant::Float32(-f32::NAN), Variant::Float32(f32::NAN)),
            (Variant::Float64(-f64::NAN), Variant::Float64(f64::NAN)),
            (
                Variant::Float64(f64::INFINITY),
                Variant::Float64(f64::INFINITY),
            ),
            (
                Variant::Float32(f32::NEG_INFINITY),
                Variant::Float32(f32::NEG_INFINITY),
            ),
            (Variant::Float64(-0.0), Variant::Float64(0.0)),
        ] {
            assert_eq!(
                decide_property_write(Some(&old), Some(&old), Some(&new)),
                PropertyWriteDecision::AlreadySynchronized
            );
        }
        assert!(!same_value(
            Some(&Variant::Float64(f64::NAN)),
            Some(&Variant::Float64(f64::INFINITY))
        ));
    }

    #[test]
    fn equal_values_are_pure_decisions() {
        let value = Variant::Bool(true);
        assert_eq!(
            decide_property_write(Some(&value), Some(&value), Some(&value)),
            PropertyWriteDecision::AlreadySynchronized
        );
    }
}
