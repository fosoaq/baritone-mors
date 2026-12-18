// Ported from cabaletta/baritone at 1b8e87c: src/api/java/baritone/api/schematic/mask/ (Mask, AbstractMask, StaticMask, PreComputedMask,
// shape/SphereMask, shape/CylinderMask, operator/NotMask, operator/BinaryOperatorMask). LGPL-3.0-or-later, see lib.rs.
//
// Upstream has an interface with a default method for each operator and a class for each shape. Here a mask is one enum: the shapes, the operators
// over other masks, and the pre-computed table. Every upstream mask but the schematics' own (`MaskSchematic`, which looks at the block now there)
// is static, so one function answers all of them.
use std::sync::Arc;

/// `BooleanBinaryOperators`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operator {
    Or,
    And,
    Xor,
}

impl Operator {
    fn apply(self, a: bool, b: bool) -> bool {
        match self {
            Operator::Or => a || b,
            Operator::And => a && b,
            Operator::Xor => a ^ b,
        }
    }
}

/// An axis of the world, for a cylinder's alignment (`Direction.Axis`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
}

/// `StaticMask` and the masks that compose it.
#[derive(Clone, Debug)]
pub enum StaticMask {
    /// `SphereMask`.
    Sphere { width: i32, height: i32, length: i32, filled: bool },
    /// `CylinderMask`.
    Cylinder { width: i32, height: i32, length: i32, filled: bool, alignment: Axis },
    /// `NotMask.Static`.
    Not(Box<StaticMask>),
    /// `BinaryOperatorMask.Static`.
    Binary { a: Box<StaticMask>, b: Box<StaticMask>, operator: Operator },
    /// `PreComputedMask`: indexed `(y * length + z) * width + x`.
    Computed { width: i32, height: i32, length: i32, bits: Arc<Vec<bool>> },
}

impl StaticMask {
    /// `SphereMask.<init>`.
    pub fn sphere(width: i32, height: i32, length: i32, filled: bool) -> StaticMask {
        StaticMask::Sphere { width, height, length, filled }
    }

    /// `CylinderMask.<init>`.
    pub fn cylinder(width: i32, height: i32, length: i32, filled: bool, alignment: Axis) -> StaticMask {
        StaticMask::Cylinder { width, height, length, filled, alignment }
    }

    /// `StaticMask.union`.
    pub fn union(self, other: StaticMask) -> StaticMask {
        StaticMask::Binary { a: Box::new(self), b: Box::new(other), operator: Operator::Or }
    }

    /// `StaticMask.intersection`.
    pub fn intersection(self, other: StaticMask) -> StaticMask {
        StaticMask::Binary { a: Box::new(self), b: Box::new(other), operator: Operator::And }
    }

    /// `StaticMask.xor`.
    pub fn xor(self, other: StaticMask) -> StaticMask {
        StaticMask::Binary { a: Box::new(self), b: Box::new(other), operator: Operator::Xor }
    }

    /// `Mask.widthX`.
    pub fn width_x(&self) -> i32 {
        match self {
            StaticMask::Sphere { width, .. } | StaticMask::Cylinder { width, .. } | StaticMask::Computed { width, .. } => *width,
            StaticMask::Not(m) => m.width_x(),
            StaticMask::Binary { a, b, .. } => a.width_x().max(b.width_x()),
        }
    }

    /// `Mask.heightY`.
    pub fn height_y(&self) -> i32 {
        match self {
            StaticMask::Sphere { height, .. } | StaticMask::Cylinder { height, .. } | StaticMask::Computed { height, .. } => *height,
            StaticMask::Not(m) => m.height_y(),
            StaticMask::Binary { a, b, .. } => a.height_y().max(b.height_y()),
        }
    }

    /// `Mask.lengthZ`.
    pub fn length_z(&self) -> i32 {
        match self {
            StaticMask::Sphere { length, .. } | StaticMask::Cylinder { length, .. } | StaticMask::Computed { length, .. } => *length,
            StaticMask::Not(m) => m.length_z(),
            StaticMask::Binary { a, b, .. } => a.length_z().max(b.length_z()),
        }
    }

    /// `StaticMask.partOfMask(int,int,int)`.
    pub fn part_of_mask(&self, x: i32, y: i32, z: i32) -> bool {
        match self {
            StaticMask::Sphere { width, height, length, filled } => {
                let (cx, cy, cz) = (f64::from(*width) / 2.0, f64::from(*height) / 2.0, f64::from(*length) / 2.0);
                let (rx, ry, rz) = (cx * cx, cy * cy, cz * cz);
                let outside = |dx: f64, dy: f64, dz: f64| dx * dx / rx + dy * dy / ry + dz * dz / rz > 1.0;
                let dx = ((f64::from(x) + 0.5) - cx).abs();
                let dy = ((f64::from(y) + 0.5) - cy).abs();
                let dz = ((f64::from(z) + 0.5) - cz).abs();
                if outside(dx, dy, dz) {
                    return false;
                }
                *filled || outside(dx + 1.0, dy, dz) || outside(dx, dy + 1.0, dz) || outside(dx, dy, dz + 1.0)
            }
            StaticMask::Cylinder { width, height, length, filled, alignment } => {
                let a_of = |x: i32, y: i32| if *alignment == Axis::X { y } else { x };
                let b_of = |y: i32, z: i32| if *alignment == Axis::Z { y } else { z };
                let center_a = f64::from(a_of(*width, *height)) / 2.0;
                let center_b = f64::from(b_of(*height, *length)) / 2.0;
                let radius_sq_a = (center_a - 1.0) * (center_a - 1.0);
                let radius_sq_b = (center_b - 1.0) * (center_b - 1.0);
                let outside = |da: f64, db: f64| da * da / radius_sq_a + db * db / radius_sq_b > 1.0;
                let da = ((f64::from(a_of(x, y)) + 0.5) - center_a).abs();
                let db = ((f64::from(b_of(y, z)) + 0.5) - center_b).abs();
                if outside(da, db) {
                    return false;
                }
                *filled || outside(da + 1.0, db) || outside(da, db + 1.0)
            }
            StaticMask::Not(m) => !m.part_of_mask(x, y, z),
            StaticMask::Binary { a, b, operator } => {
                let inside = |m: &StaticMask| x < m.width_x() && y < m.height_y() && z < m.length_z() && m.part_of_mask(x, y, z);
                operator.apply(inside(a), inside(b))
            }
            StaticMask::Computed { width, height, length, bits } => {
                if x < 0 || y < 0 || z < 0 || x >= *width || y >= *height || z >= *length {
                    return false;
                }
                bits[((y * length + z) * width + x) as usize]
            }
        }
    }

    /// `StaticMask.compute`: the answer for every position, kept.
    pub fn compute(&self) -> StaticMask {
        let (w, h, l) = (self.width_x(), self.height_y(), self.length_z());
        let mut bits = Vec::with_capacity((w.max(0) * h.max(0) * l.max(0)) as usize);
        for y in 0..h {
            for z in 0..l {
                for x in 0..w {
                    bits.push(self.part_of_mask(x, y, z));
                }
            }
        }
        StaticMask::Computed { width: w, height: h, length: l, bits: Arc::new(bits) }
    }
}

/// `StaticMask.not`.
impl std::ops::Not for StaticMask {
    type Output = StaticMask;

    fn not(self) -> StaticMask {
        StaticMask::Not(Box::new(self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filled_sphere_is_round_and_a_hollow_one_is_a_skin() {
        let filled = StaticMask::sphere(9, 9, 9, true);
        let hollow = StaticMask::sphere(9, 9, 9, false);
        assert!(filled.part_of_mask(4, 4, 4));
        assert!(!hollow.part_of_mask(4, 4, 4));
        assert!(!filled.part_of_mask(0, 0, 0));
        assert!(hollow.part_of_mask(4, 4, 0) && hollow.part_of_mask(4, 0, 4) && hollow.part_of_mask(0, 4, 4));
        let count = |m: &StaticMask| (0..9).flat_map(|x| (0..9).flat_map(move |y| (0..9).map(move |z| (x, y, z)))).filter(|&(x, y, z)| m.part_of_mask(x, y, z)).count();
        assert!(count(&hollow) < count(&filled) / 2);
        // symmetric about the centre
        assert_eq!(filled.part_of_mask(1, 4, 6), filled.part_of_mask(7, 4, 2));
    }

    #[test]
    fn a_cylinder_follows_its_axis() {
        let up = StaticMask::cylinder(9, 5, 9, true, Axis::Y);
        assert!(up.part_of_mask(4, 0, 4) && up.part_of_mask(4, 4, 4) && !up.part_of_mask(0, 2, 0));
        let along_x = StaticMask::cylinder(5, 9, 9, true, Axis::X);
        assert!(along_x.part_of_mask(0, 4, 4) && along_x.part_of_mask(4, 4, 4) && !along_x.part_of_mask(2, 0, 0));
    }

    #[test]
    fn operators_compose_and_a_computed_mask_agrees() {
        let a = StaticMask::sphere(7, 7, 7, true);
        let b = StaticMask::cylinder(7, 7, 7, true, Axis::Y);
        let both = a.clone().intersection(b.clone());
        let either = a.clone().union(b.clone());
        let neither = !either.clone();
        for x in 0..7 {
            for y in 0..7 {
                for z in 0..7 {
                    let (pa, pb) = (a.part_of_mask(x, y, z), b.part_of_mask(x, y, z));
                    assert_eq!(both.part_of_mask(x, y, z), pa && pb);
                    assert_eq!(either.part_of_mask(x, y, z), pa || pb);
                    assert_eq!(neither.part_of_mask(x, y, z), !(pa || pb));
                    assert_eq!(a.clone().xor(b.clone()).part_of_mask(x, y, z), pa ^ pb);
                    assert_eq!(either.compute().part_of_mask(x, y, z), pa || pb);
                }
            }
        }
        assert!(!either.compute().part_of_mask(7, 0, 0));
    }

    #[test]
    fn a_binary_mask_is_as_big_as_the_bigger_and_false_outside_the_smaller() {
        let small = StaticMask::sphere(3, 3, 3, true);
        let big = StaticMask::sphere(9, 9, 9, true);
        let u = small.clone().union(big.clone());
        assert_eq!((u.width_x(), u.height_y(), u.length_z()), (9, 9, 9));
        assert!(u.part_of_mask(4, 4, 4));
    }
}
