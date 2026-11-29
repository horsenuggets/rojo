use std::cmp::Ordering;

use rbx_dom_weak::types::{PhysicalProperties, Variant, Vector3};

/// Replaces any NaN with one canonical NaN. Files store NaN without its sign or
/// payload, and Luau's `0/0` is a negative NaN on some platforms, so every NaN
/// must sort and hash the same or a value would never match its saved copy.
pub trait CanonicalNan: Copy {
    fn canonical_nan(self) -> Self;
}

impl CanonicalNan for f32 {
    fn canonical_nan(self) -> Self {
        if self.is_nan() {
            f32::NAN
        } else {
            self
        }
    }
}

impl CanonicalNan for f64 {
    fn canonical_nan(self) -> Self {
        if self.is_nan() {
            f64::NAN
        } else {
            self
        }
    }
}

/// Orders keypoint times, with every NaN equal and after every number.
pub fn compare_times(a: f32, b: f32) -> Ordering {
    a.canonical_nan().total_cmp(&b.canonical_nan())
}

/// Selects exact or approximate finite comparison. Both policies treat every
/// NaN as equal and infinity as equal only to itself, not its finite neighbor.
macro_rules! float_eq {
    ($exact:expr, $Ty:ty, $a:expr, $b:expr) => {{
        let (a, b): ($Ty, $Ty) = ($a, $b);
        if !$exact && a.is_finite() && b.is_finite() {
            float_cmp::approx_eq!($Ty, a, b)
        } else {
            a == b || a.is_nan() && b.is_nan()
        }
    }};
}

/// Compares variants with approximate finite float equality for reconciliation.
pub fn variant_eq(variant_a: &Variant, variant_b: &Variant) -> bool {
    variant_eq_with::<false>(variant_a, variant_b)
}

/// Compares native values exactly at persistence boundaries, so even adjacent
/// representable numbers are saved. Signed zeros and all NaNs remain equal;
/// NaN payloads are not part of the persistence contract.
pub fn variant_eq_exact(variant_a: &Variant, variant_b: &Variant) -> bool {
    variant_eq_with::<true>(variant_a, variant_b)
}

fn variant_eq_with<const EXACT: bool>(variant_a: &Variant, variant_b: &Variant) -> bool {
    if variant_a.ty() != variant_b.ty() {
        return false;
    }

    match (variant_a, variant_b) {
        (Variant::AssetContentMap(a), Variant::AssetContentMap(b)) => a == b,
        (Variant::Attributes(a), Variant::Attributes(b)) => {
            // If they're not the same size, we can just abort
            if a.len() != b.len() {
                return false;
            }

            // Since Attributes are stored with a BTreeMap, the keys are sorted
            // and we can compare each map's keys in order.
            for ((a_name, a_value), (b_name, b_value)) in a.iter().zip(b.iter()) {
                if !(a_name == b_name && variant_eq_with::<EXACT>(a_value, b_value)) {
                    return false;
                }
            }

            true
        }
        (Variant::Axes(a), Variant::Axes(b)) => a == b,
        (Variant::BinaryString(a), Variant::BinaryString(b)) => a == b,
        (Variant::Bool(a), Variant::Bool(b)) => a == b,
        (Variant::BrickColor(a), Variant::BrickColor(b)) => a == b,
        (Variant::CFrame(a), Variant::CFrame(b)) => {
            vector_eq::<EXACT>(&a.position, &b.position)
                && vector_eq::<EXACT>(&a.orientation.x, &b.orientation.x)
                && vector_eq::<EXACT>(&a.orientation.y, &b.orientation.y)
                && vector_eq::<EXACT>(&a.orientation.z, &b.orientation.z)
        }
        (Variant::Color3(a), Variant::Color3(b)) => {
            float_eq!(EXACT, f32, a.r, b.r)
                && float_eq!(EXACT, f32, a.g, b.g)
                && float_eq!(EXACT, f32, a.b, b.b)
        }
        (Variant::Color3uint8(a), Variant::Color3uint8(b)) => a == b,
        (Variant::ColorSequence(a), Variant::ColorSequence(b)) => {
            if a.keypoints.len() != b.keypoints.len() {
                return false;
            }
            let mut a_keypoints: Vec<_> = a.keypoints.iter().collect();
            let mut b_keypoints: Vec<_> = b.keypoints.iter().collect();
            a_keypoints.sort_unstable_by(|k1, k2| compare_times(k1.time, k2.time));
            b_keypoints.sort_unstable_by(|k1, k2| compare_times(k1.time, k2.time));

            for (a_kp, b_kp) in a_keypoints.iter().zip(b_keypoints) {
                if !(float_eq!(EXACT, f32, a_kp.time, b_kp.time)
                    && float_eq!(EXACT, f32, a_kp.color.r, b_kp.color.r)
                    && float_eq!(EXACT, f32, a_kp.color.g, b_kp.color.g)
                    && float_eq!(EXACT, f32, a_kp.color.b, b_kp.color.b))
                {
                    return false;
                }
            }
            true
        }
        (Variant::Content(a), Variant::Content(b)) => a == b,
        (Variant::ContentId(a), Variant::ContentId(b)) => a == b,
        (Variant::Enum(a), Variant::Enum(b)) => a == b,
        (Variant::EnumItem(a), Variant::EnumItem(b)) => a == b,
        (Variant::Faces(a), Variant::Faces(b)) => a == b,
        (Variant::Float32(a), Variant::Float32(b)) => float_eq!(EXACT, f32, *a, *b),
        (Variant::Float64(a), Variant::Float64(b)) => float_eq!(EXACT, f64, *a, *b),
        (Variant::Font(a), Variant::Font(b)) => {
            a.weight == b.weight
                && a.style == b.style
                && a.family == b.family
                && a.cached_face_id == b.cached_face_id
        }
        (Variant::Int32(a), Variant::Int32(b)) => a == b,
        (Variant::Int64(a), Variant::Int64(b)) => a == b,
        (Variant::MaterialColors(a), Variant::MaterialColors(b)) => a.encode() == b.encode(),
        (Variant::NetAssetRef(a), Variant::NetAssetRef(b)) => a == b,
        (Variant::NumberRange(a), Variant::NumberRange(b)) => {
            float_eq!(EXACT, f32, a.max, b.max) && float_eq!(EXACT, f32, a.min, b.min)
        }
        (Variant::NumberSequence(a), Variant::NumberSequence(b)) => {
            if a.keypoints.len() != b.keypoints.len() {
                return false;
            }
            let mut a_keypoints: Vec<_> = a.keypoints.iter().collect();
            let mut b_keypoints: Vec<_> = b.keypoints.iter().collect();
            a_keypoints.sort_unstable_by(|k1, k2| compare_times(k1.time, k2.time));
            b_keypoints.sort_unstable_by(|k1, k2| compare_times(k1.time, k2.time));

            for (a_kp, b_kp) in a_keypoints.iter().zip(b_keypoints) {
                if !(float_eq!(EXACT, f32, a_kp.time, b_kp.time)
                    && float_eq!(EXACT, f32, a_kp.value, b_kp.value)
                    && float_eq!(EXACT, f32, a_kp.envelope, b_kp.envelope))
                {
                    return false;
                }
            }
            true
        }
        (Variant::OptionalCFrame(a), Variant::OptionalCFrame(b)) => match (a, b) {
            (Some(a), Some(b)) => {
                vector_eq::<EXACT>(&a.position, &b.position)
                    && vector_eq::<EXACT>(&a.orientation.x, &b.orientation.x)
                    && vector_eq::<EXACT>(&a.orientation.y, &b.orientation.y)
                    && vector_eq::<EXACT>(&a.orientation.z, &b.orientation.z)
            }
            (None, None) => true,
            _ => false,
        },
        (Variant::PhysicalProperties(a), Variant::PhysicalProperties(b)) => match (a, b) {
            (PhysicalProperties::Default, PhysicalProperties::Default) => true,
            (PhysicalProperties::Custom(a2), PhysicalProperties::Custom(b2)) => {
                float_eq!(EXACT, f32, a2.density(), b2.density())
                    && float_eq!(EXACT, f32, a2.elasticity(), b2.elasticity())
                    && float_eq!(EXACT, f32, a2.friction(), b2.friction())
                    && float_eq!(EXACT, f32, a2.elasticity_weight(), b2.elasticity_weight())
                    && float_eq!(EXACT, f32, a2.friction_weight(), b2.friction_weight())
                    && float_eq!(
                        EXACT,
                        f32,
                        a2.acoustic_absorption(),
                        b2.acoustic_absorption()
                    )
            }
            _ => false,
        },
        (Variant::Ray(a), Variant::Ray(b)) => {
            vector_eq::<EXACT>(&a.direction, &b.direction)
                && vector_eq::<EXACT>(&a.origin, &b.origin)
        }
        (Variant::Rect(a), Variant::Rect(b)) => {
            float_eq!(EXACT, f32, a.max.x, b.max.x)
                && float_eq!(EXACT, f32, a.max.y, b.max.y)
                && float_eq!(EXACT, f32, a.min.x, b.min.x)
                && float_eq!(EXACT, f32, a.min.y, b.min.y)
        }
        (Variant::Ref(a), Variant::Ref(b)) => a == b,
        (Variant::Region3(a), Variant::Region3(b)) => {
            vector_eq::<EXACT>(&a.max, &b.max) && vector_eq::<EXACT>(&a.min, &b.min)
        }
        (Variant::Region3int16(a), Variant::Region3int16(b)) => a == b,
        (Variant::SecurityCapabilities(a), Variant::SecurityCapabilities(b)) => a == b,
        (Variant::SharedString(a), Variant::SharedString(b)) => a == b,
        (Variant::Tags(a), Variant::Tags(b)) => {
            let mut a_sorted: Vec<&str> = a.iter().collect();
            let mut b_sorted: Vec<&str> = b.iter().collect();
            if a_sorted.len() == b_sorted.len() {
                a_sorted.sort_unstable();
                b_sorted.sort_unstable();
                for (a_tag, b_tag) in a_sorted.into_iter().zip(b_sorted) {
                    if a_tag != b_tag {
                        return false;
                    }
                }
                true
            } else {
                false
            }
        }
        (Variant::UDim(a), Variant::UDim(b)) => {
            float_eq!(EXACT, f32, a.scale, b.scale) && a.offset == b.offset
        }
        (Variant::UDim2(a), Variant::UDim2(b)) => {
            float_eq!(EXACT, f32, a.x.scale, b.x.scale)
                && a.x.offset == b.x.offset
                && float_eq!(EXACT, f32, a.y.scale, b.y.scale)
                && a.y.offset == b.y.offset
        }
        (Variant::UniqueId(a), Variant::UniqueId(b)) => a == b,
        (Variant::String(a), Variant::String(b)) => a == b,
        (Variant::Vector2(a), Variant::Vector2(b)) => {
            float_eq!(EXACT, f32, a.x, b.x) && float_eq!(EXACT, f32, a.y, b.y)
        }
        (Variant::Vector2int16(a), Variant::Vector2int16(b)) => a == b,
        (Variant::Vector3(a), Variant::Vector3(b)) => vector_eq::<EXACT>(a, b),
        (Variant::Vector3int16(a), Variant::Vector3int16(b)) => a == b,
        (a, b) => panic!(
            "unsupport variant comparison: {:?} and {:?}",
            a.ty(),
            b.ty()
        ),
    }
}

#[inline(always)]
fn vector_eq<const EXACT: bool>(a: &Vector3, b: &Vector3) -> bool {
    float_eq!(EXACT, f32, a.x, b.x)
        && float_eq!(EXACT, f32, a.y, b.y)
        && float_eq!(EXACT, f32, a.z, b.z)
}

#[cfg(test)]
mod test {
    use super::*;
    use rbx_dom_weak::types::{
        Color3, ColorSequence, ColorSequenceKeypoint, NumberSequence, NumberSequenceKeypoint,
    };

    #[test]
    fn asset_content_map_equality_is_exact_under_both_policies() {
        use rbx_dom_weak::types::AssetContentMap;

        let mut values = vec![AssetContentMap::new()];
        for bundle in [
            None,
            Some(9_007_199_254_740_993),
            Some(-9_007_199_254_740_993),
        ] {
            for entries in [
                vec![],
                vec![("a", b"bc".as_slice())],
                vec![("ab", b"c".as_slice())],
                vec![("a", b"bd".as_slice())],
            ] {
                let mut map = AssetContentMap::new();
                map.set_bundle_asset_id(bundle);
                for (key, data) in entries {
                    map.insert(key.into(), data.to_vec().into());
                }
                if !values.contains(&map) {
                    values.push(map);
                }
            }
        }
        for (i, a) in values.iter().enumerate() {
            for (j, b) in values.iter().enumerate() {
                let a = Variant::AssetContentMap(a.clone());
                let b = Variant::AssetContentMap(b.clone());
                assert_eq!(variant_eq(&a, &b), i == j);
                assert_eq!(variant_eq_exact(&a, &b), i == j);
            }
        }
        // Existing reconciliation still deliberately tolerates adjacent finite floats.
        assert!(variant_eq(
            &Variant::Float32(1.0),
            &Variant::Float32(1.0 + f32::EPSILON)
        ));
    }

    #[test]
    fn exact_policy_reaches_nested_attributes_sequences_and_cframe_components() {
        use rbx_dom_weak::types::{Attributes, CFrame, Matrix3};

        let values = |value: f32| {
            let mut orientation = Matrix3::identity();
            orientation.x.y = value;
            let frame = CFrame::new(Vector3::new(value, 0.0, 0.0), orientation);
            let mut attributes = Attributes::new();
            attributes.insert("Value".into(), Variant::Float32(value));
            let mut nested = Attributes::new();
            nested.insert("Nested".into(), attributes.into());
            vec![
                Variant::Attributes(nested),
                Variant::CFrame(frame),
                Variant::OptionalCFrame(Some(frame)),
                Variant::Vector3(Vector3::new(0.0, value, 0.0)),
                Variant::ColorSequence(ColorSequence {
                    keypoints: vec![ColorSequenceKeypoint::new(
                        value,
                        Color3::new(value, 0.0, 0.0),
                    )],
                }),
                Variant::NumberSequence(NumberSequence {
                    keypoints: vec![NumberSequenceKeypoint::new(value, value, value)],
                }),
            ]
        };
        for (a, b) in [
            (2.0, f32::from_bits(2.0_f32.to_bits() + 1)),
            (0.0, f32::from_bits(1)),
        ] {
            for (old, new) in values(a).into_iter().zip(values(b)) {
                assert!(variant_eq(&old, &new), "Reconciliation changed for {old:?}");
                assert!(!variant_eq_exact(&old, &new), "Persistence lost {new:?}");
                assert!(variant_eq_exact(&old, &old));
                assert!(variant_eq_exact(&new, &new));
            }
        }
        for (old, new) in values(-f32::NAN).into_iter().zip(values(f32::NAN)) {
            assert!(variant_eq_exact(&old, &new));
        }
        // Check orientation independently of position and each keypoint component
        // independently of the others, so one comparison cannot hide a missing one.
        let base = CFrame::new(Vector3::new(0.0, 0.0, 0.0), Matrix3::identity());
        for axis in 0..3 {
            let mut changed = base;
            match axis {
                0 => changed.orientation.x.y = f32::from_bits(1),
                1 => changed.orientation.y.z = f32::from_bits(1),
                _ => changed.orientation.z.x = f32::from_bits(1),
            }
            for wrap in [Variant::CFrame, |frame| {
                Variant::OptionalCFrame(Some(frame))
            }] {
                assert!(!variant_eq_exact(&wrap(base), &wrap(changed)));
            }
        }
        for component in 0..3 {
            let base = NumberSequenceKeypoint::new(0.5, 2.0, 1.0);
            let mut changed = base;
            let field = match component {
                0 => &mut changed.time,
                1 => &mut changed.value,
                _ => &mut changed.envelope,
            };
            *field = f32::from_bits(field.to_bits() + 1);
            assert!(!variant_eq_exact(
                &Variant::NumberSequence(NumberSequence {
                    keypoints: vec![base]
                }),
                &Variant::NumberSequence(NumberSequence {
                    keypoints: vec![changed]
                }),
            ));
        }
    }

    /// Compares every pair of special values, which must only equal themselves.
    #[test]
    fn special_floats_only_equal_themselves() {
        let values = [
            0.0,
            1.0,
            f32::MAX,
            f32::MIN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
        ];
        for (i, &a) in values.iter().enumerate() {
            for (j, &b) in values.iter().enumerate() {
                for (left, right) in [
                    (Variant::Float32(a), Variant::Float32(b)),
                    (Variant::Float64(a.into()), Variant::Float64(b.into())),
                    (
                        Vector3::new(0.0, a, 0.0).into(),
                        Vector3::new(0.0, b, 0.0).into(),
                    ),
                ] {
                    assert_eq!(variant_eq(&left, &right), i == j, "{left:?} and {right:?}");
                    assert_eq!(
                        variant_eq_exact(&left, &right),
                        i == j,
                        "{left:?} and {right:?}"
                    );
                }
            }
        }
        assert!(variant_eq(
            &Variant::Float32(1.0),
            &Variant::Float32(1.0 + f32::EPSILON)
        ));
    }

    #[test]
    fn sequences_with_nan_times_compare_without_panicking() {
        let sequence = |time: f32| {
            Variant::NumberSequence(NumberSequence {
                keypoints: vec![
                    NumberSequenceKeypoint::new(time, 0.0, 0.0),
                    NumberSequenceKeypoint::new(1.0, 1.0, 0.0),
                ],
            })
        };
        assert!(variant_eq(&sequence(f32::NAN), &sequence(f32::NAN)));
        assert!(!variant_eq(&sequence(f32::NAN), &sequence(0.0)));
    }

    /// A NaN time read back from a file is always positive, so a sequence with
    /// a negative NaN time must still equal its saved copy, in both sequence
    /// types and whichever side the NaN keypoint starts on.
    #[test]
    fn sequences_match_their_saved_copy_whatever_the_nan_sign() {
        let negative_nan = -f32::NAN;
        assert!(negative_nan.is_sign_negative());
        for first in [true, false] {
            let order = |nan_time: f32| {
                let mut times = vec![nan_time, 0.5];
                if !first {
                    times.reverse();
                }
                times
            };
            let numbers = |nan_time: f32| {
                Variant::NumberSequence(NumberSequence {
                    keypoints: order(nan_time)
                        .into_iter()
                        .map(|time| NumberSequenceKeypoint::new(time, 1.0, 0.0))
                        .collect(),
                })
            };
            let colors = |nan_time: f32| {
                Variant::ColorSequence(ColorSequence {
                    keypoints: order(nan_time)
                        .into_iter()
                        .map(|time| ColorSequenceKeypoint::new(time, Color3::new(1.0, 0.0, 0.0)))
                        .collect(),
                })
            };
            for build in [&numbers as &dyn Fn(f32) -> Variant, &colors] {
                assert!(variant_eq(&build(negative_nan), &build(f32::NAN)));
            }
        }
    }
}
