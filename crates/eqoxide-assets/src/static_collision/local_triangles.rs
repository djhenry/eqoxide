//! Exact local area and conservative indexed bounds for binary32 GLB geometry.

use super::{CollisionBounds, InstanceSpec, MeshSpec};
use crate::static_decode::validate_matrix;
use anyhow::{ensure, Result};

// Each binary32 product is exact in binary64. Computing the minor from
// position products also avoids rounding away small terms in edge subtraction.
pub(super) fn nonzero_area([a, b, c]: [[f32; 3]; 3]) -> bool {
    let [a, b, c] = [a, b, c].map(|p| p.map(f64::from));
    [(1, 2), (2, 0), (0, 1)].into_iter().any(|(i, j)| {
        leading_component([
            a[i] * b[j],
            -a[j] * b[i],
            b[i] * c[j],
            -b[j] * c[i],
            c[i] * a[j],
            -c[j] * a[i],
        ]) != 0.
    })
}

pub(super) fn world_bounds(
    meshes: &[MeshSpec<'_>],
    instances: &[InstanceSpec],
) -> Result<CollisionBounds> {
    let mut lower = [f32::INFINITY; 3];
    let mut upper = [f32::NEG_INFINITY; 3];
    for instance in instances {
        // The asset matrix was validated on parse. Check the server frame too.
        validate_matrix(instance.server)?;
        let asset = instance.asset.map(|col| col.map(f64::from));
        let mesh = &meshes[instance.mesh_index];
        for indices in &mesh.indices {
            for lane in 0..indices.count() {
                let p: [f32; 3] = mesh.positions.float(indices.index(lane)? as usize)?;
                let [x, y, z] = p.map(f64::from);
                for axis in 0..3 {
                    let (min, max) = coordinate_bounds([
                        asset[0][axis] * x,
                        asset[1][axis] * y,
                        asset[2][axis] * z,
                        asset[3][axis],
                    ])?;
                    lower[axis] = lower[axis].min(min);
                    upper[axis] = upper[axis].max(max);
                }
            }
        }
    }
    // The server transform and local positions are an exact signed
    // permutation of the asset frame, so the same enclosure applies.
    Ok(CollisionBounds {
        min: [lower[0], -upper[2], lower[1]],
        max: [upper[0], -lower[2], upper[1]],
    })
}

fn coordinate_bounds(terms: [f64; 4]) -> Result<(f32, f32)> {
    let [a, b, c, translation] = terms;
    let mut lower = a;
    let mut upper = a;
    for term in [b, c, translation] {
        let (sum, remainder) = two_sum(lower, term);
        lower = if remainder < 0. { sum.next_down() } else { sum };
        let (sum, remainder) = two_sum(upper, term);
        upper = if remainder > 0. { sum.next_up() } else { sum };
    }
    // A conservative interval can cross the API range at a finite endpoint.
    // In that case compare the exact sum to the endpoint before narrowing.
    let limit = f64::from(f32::MAX);
    if lower < -limit {
        ensure!(
            leading_component([a, b, c, translation, limit]) >= 0.,
            "collision coordinate is outside the finite world bounds range"
        );
        lower = -limit;
    }
    if upper > limit {
        ensure!(
            leading_component([a, b, c, translation, -limit]) <= 0.,
            "collision coordinate is outside the finite world bounds range"
        );
        upper = limit;
    }
    let min = lower as f32;
    let max = upper as f32;
    Ok((
        if f64::from(min) > lower {
            min.next_down()
        } else {
            min
        },
        if f64::from(max) < upper {
            max.next_up()
        } else {
            max
        },
    ))
}

/// Rounded sum and its exact residual. These products and partial sums of
/// finite binary32 inputs stay far inside the binary64 exponent range.
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let sum = a + b;
    let b_rounded = sum - a;
    (sum, (a - (sum - b_rounded)) + (b - b_rounded))
}

/// The leading term of a nonoverlapping expansion determines its exact sign.
/// Inserting a term keeps every addition residual and discards zeros.
fn leading_component<const N: usize>(terms: [f64; N]) -> f64 {
    let mut expansion = [0.; N];
    let mut len = 0;
    for mut term in terms {
        let mut next = 0;
        for i in 0..len {
            let (sum, residual) = two_sum(term, expansion[i]);
            if residual != 0. {
                expansion[next] = residual;
                next += 1;
            }
            term = sum;
        }
        if term != 0. {
            expansion[next] = term;
            next += 1;
        }
        len = next;
    }
    expansion[..len].last().copied().unwrap_or(0.)
}

#[cfg(test)]
mod tests {
    use super::coordinate_bounds;

    #[test]
    fn affine_bounds_handle_half_ulp_and_exact_cancellation_at_the_limit() {
        let half = 2.0_f64.powi(-24);
        assert_eq!(
            coordinate_bounds([1., half, 0., 0.]).unwrap(),
            (1., 1.0_f32.next_up())
        );
        assert_eq!(
            coordinate_bounds([-1., -half, 0., 0.]).unwrap(),
            (-1.0_f32.next_up(), -1.)
        );
        let limit = f64::from(f32::MAX);
        assert_eq!(coordinate_bounds([limit, 1., -1., 0.]).unwrap().1, f32::MAX);
        assert_eq!(
            coordinate_bounds([-limit, -1., 1., 0.]).unwrap().0,
            -f32::MAX
        );
        assert!(coordinate_bounds([limit, 1., 0., 0.]).is_err());
        assert!(coordinate_bounds([-limit, -1., 0., 0.]).is_err());
    }
}
