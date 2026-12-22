//! Module with the definition of Polygon, PolygonM, PolygonZ
use super::io::MultiPartShapeWriter;
use super::polyline::GenericPolyline;
use super::traits::{GrowablePoint, HasXY, ShrinkablePoint};
use super::{
    close_points_if_not_already, ring_type_from_points_ordering, ConcreteReadableShape, EsriShape,
    GenericBBox, RingType, WritableShape,
};
use super::{Error, ShapeType};
use super::{HasShapeType, Point};
use super::{PointM, PointZ};
use super::{Polyline, PolylineM, PolylineZ};
use core::fmt;
use std::io::{Read, Seek, Write};
use std::mem::size_of;

#[cfg(feature = "geo-types")]
use geo_types::{Coord, LineString};
use std::ops::Index;
use std::slice::SliceIndex;

/// Rings composing a Polygon
///
/// `Inner` rings define holes in polygons.
///
/// In shapefile, the point ordering is what is used to know if
/// a ring is an outer or inner one:
/// - **Outer** ring => points in clockwise order
/// - **Inner** ring => points in counter-clockwise order
///
/// # Note
///
/// Rings you get access from a [`GenericPolygon`] will always have its points ordered
/// according to its type (outer, inner).
///
/// But `PolygonRing`s you create won't be reordered until you move them into
/// a [`GenericPolygon`].
///
///
/// # Example
///
/// ```
/// use shapefile::{PolygonRing, Polygon, Point};
/// // Here the points are not in the correct order to be an Outer ring for a shapefile
/// let mut points = vec![
///     Point::new(-12.0, 6.0),
///     Point::new(-12.0, -6.0),
///     Point::new(12.0, -6.0),
///     Point::new(12.0, 6.0),
///     Point::new(-12.0, 6.0),
/// ];
///
/// let mut reversed_points = points.clone();
/// reversed_points.reverse();
///
/// let ring = PolygonRing::Outer(points);
/// assert_ne!(ring.points(), reversed_points.as_slice());
/// assert_eq!(ring[0], Point::new(-12.0, 6.0));
///
/// // Now the points will be reversed
/// let polygon = Polygon::new(ring);
/// assert_eq!(polygon.rings()[0].points(), reversed_points.as_slice());
/// ```
///
/// [`GenericPolygon`]: struct.GenericPolygon.html
#[derive(Debug, Clone, PartialEq)]
pub enum PolygonRing<PointType> {
    /// The outer ring of a polygon.
    Outer(Vec<PointType>),
    /// Defines a hole in a polygon
    Inner(Vec<PointType>),
}

impl<PointType> PolygonRing<PointType> {
    /// Returns the number of points inside the ring
    ///
    /// # Example
    ///
    /// ```
    /// use shapefile::{PolygonRing, Point};
    /// let ring = PolygonRing::Inner(vec![
    ///     Point::new(-12.0, 6.0),
    ///     Point::new(-12.0, -6.0),
    ///     Point::new(12.0, -6.0),
    ///     Point::new(12.0, 6.0),
    ///     Point::new(-12.0, 6.0),
    /// ]);
    /// assert_eq!(ring.len(), 5);
    /// ```
    #[inline]
    pub fn len(&self) -> usize {
        self.points().len()
    }

    /// Returns whether the rings contains any points
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.points().is_empty()
    }

    /// Returns a non-mutable slice to the points inside the ring
    ///
    /// ```
    /// use shapefile::{PolygonRing, Point};
    /// let ring = PolygonRing::Inner(vec![
    ///     Point::new(-12.0, 6.0),
    ///     Point::new(-12.0, -6.0),
    ///     Point::new(12.0, -6.0),
    ///     Point::new(12.0, 6.0),
    ///     Point::new(-12.0, 6.0),
    /// ]);
    /// assert_eq!(ring.points()[2], Point::new(12.0, -6.0));
    /// ```
    #[inline]
    pub fn points(&self) -> &[PointType] {
        match self {
            PolygonRing::Outer(points) => points,
            PolygonRing::Inner(points) => points,
        }
    }

    /// Consumes the ring and returns its points
    #[inline]
    pub fn into_inner(self) -> Vec<PointType> {
        match self {
            PolygonRing::Outer(points) => points,
            PolygonRing::Inner(points) => points,
        }
    }

    #[inline]
    fn points_vec_mut(&mut self) -> &mut Vec<PointType> {
        match self {
            PolygonRing::Outer(points) => points,
            PolygonRing::Inner(points) => points,
        }
    }
}

impl<PointType> AsRef<[PointType]> for PolygonRing<PointType> {
    fn as_ref(&self) -> &[PointType] {
        self.points()
    }
}

impl<PointType> PolygonRing<PointType>
where
    PointType: Copy + PartialEq + HasXY,
{
    fn close_and_reorder(&mut self) {
        self.close_if_not_already_closed();
        self.correctly_order_points();
    }

    fn close_if_not_already_closed(&mut self) {
        close_points_if_not_already(self.points_vec_mut())
    }

    fn correctly_order_points(&mut self) {
        let points = self.points_vec_mut();
        let actual_ring_type = super::ring_type_from_points_ordering(points);
        match (self, actual_ring_type) {
            (PolygonRing::Outer(points), RingType::InnerRing)
            | (PolygonRing::Inner(points), RingType::OuterRing) => {
                points.reverse();
            }
            _ => {}
        }
    }
}

impl<PointType, I: SliceIndex<[PointType]>> Index<I> for PolygonRing<PointType> {
    type Output = I::Output;

    fn index(&self, index: I) -> &Self::Output {
        Index::index(self.points(), index)
    }
}

impl<PointType: HasXY> From<Vec<PointType>> for PolygonRing<PointType> {
    fn from(p: Vec<PointType>) -> Self {
        match ring_type_from_points_ordering(&p) {
            RingType::OuterRing => PolygonRing::Outer(p),
            RingType::InnerRing => PolygonRing::Inner(p),
        }
    }
}

// TODO a Polygon is a connected sequence of 4 or more points
/// Generic struct to create Polygon; PolygonM, PolygonZ
///
/// Polygons can have multiple parts (or rings)
///
/// To create a polygon with only one part use [`new`].
///
/// To create a polygon with multiple rings use [`with_rings`].
///
/// # Notes
/// - A Polygon ring is a connected sequence of 4 or more points
///   **(this is not checked)**
/// - Polygon's rings MUST be closed (the first and last points MUST be the same) (p 13/34)
///   **(this is done by the constructors if you do not do it yourself)**
/// - The order of rings is not significant (p 13/34)
/// - A polygon may have multiple [`Outer`] rings (p12/34)
///
///
/// # geo-types
///
/// shapefile's Polygons can be converted to geo-types's `MultiPolygon<f64>`,
/// but not geo-types's Polygon<f64> as they only allow polygons with one outer ring.
///
/// geo-types's `Polygon<f64>` and `MultiPolygon<f64>` can be converted to shapefile's Polygon
///
/// ```
/// # #[cfg(feature = "geo-types")]
/// # fn main() -> Result<(), shapefile::Error>{
/// let mut polygons = shapefile::read_shapes_as::<_, shapefile::PolygonM>("tests/data/polygonm.shp")?;
/// let geo_polygon: geo_types::MultiPolygon<f64> = polygons.pop().unwrap().try_into()?;
/// let polygon = shapefile::PolygonZ::from(geo_polygon);
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "geo-types"))]
/// # fn main() {}
/// ```
///
/// [`new`]: #method.new
/// [`with_rings`]: #method.with_rings
/// [`Outer`]: enum.PolygonRing.html#variant.Outer
#[derive(Debug, Clone, PartialEq)]
pub struct GenericPolygon<PointType> {
    bbox: GenericBBox<PointType>,
    rings: Vec<PolygonRing<PointType>>,
}

impl<PointType> GenericPolygon<PointType>
where
    PointType: ShrinkablePoint + GrowablePoint + PartialEq + HasXY + Copy,
{
    /// Creates a polygon with only one ring
    ///
    /// The ring will be closed if it is not
    /// (shapefiles requires the first and last point to be equal)
    ///
    /// The ring points may be reordered to match their type
    /// (see [`PolygonRing`])
    ///
    /// # Examples
    ///
    /// ```
    /// use shapefile::{PolygonRing, PointZ, PolygonZ, NO_DATA};
    /// let ring = PolygonRing::Outer(vec![
    ///     PointZ::new(0.0, 0.0, 0.0, NO_DATA),
    ///     PointZ::new(0.0, 1.0, 0.0, NO_DATA),
    ///     PointZ::new(1.0, 1.0, 0.0, NO_DATA),
    ///     PointZ::new(1.0, 0.0, 0.0, NO_DATA),
    /// ]);
    /// let poly = PolygonZ::new(ring);
    /// assert_eq!(poly.rings()[0].points().first(), poly.rings()[0].points().last());
    /// ```
    ///
    /// [`PolygonRing`]: enum.PolygonRing.html
    pub fn new(mut ring: PolygonRing<PointType>) -> Self {
        ring.close_and_reorder();
        Self::with_rings(vec![ring])
    }
}

impl<PointType> GenericPolygon<PointType>
where
    PointType: GrowablePoint + ShrinkablePoint + PartialEq + HasXY + Copy,
{
    /// Creates a polygon with multiple rings
    ///
    /// The ring will be closed if it is not
    /// (shapefiles requires the first and last point to be equal)
    ///
    /// The ring points may be reordered to match their type
    /// (see [`PolygonRing`])
    ///
    ///
    /// # Example
    ///
    /// ```
    /// use shapefile::{PolygonRing, Point, Polygon};
    /// let polygon = Polygon::with_rings(vec![
    ///     PolygonRing::Outer(vec![
    ///         Point::new(-120.0, 60.0),
    ///         Point::new(-120.0, -60.0),
    ///         Point::new(120.0, -60.0),
    ///         Point::new(120.0, 60.0),
    ///         Point::new(-120.0, 60.0),
    ///     ]),
    ///     PolygonRing::Inner(vec![
    ///          Point::new(-60.0, 30.0),
    ///          Point::new(60.0, 30.0),
    ///          Point::new(60.0, -30.0),
    ///          Point::new(-60.0, -30.0),
    ///          Point::new(-60.0, 30.0),
    ///     ]),
    /// ]);
    ///
    /// assert_eq!(polygon.rings().len(), 2);
    /// ```
    ///
    /// [`PolygonRing`]: enum.PolygonRing.html
    pub fn with_rings(mut rings: Vec<PolygonRing<PointType>>) -> Self {
        rings.iter_mut().for_each(PolygonRing::close_and_reorder);
        let mut bbox = GenericBBox::<PointType>::from_points(rings[0].points());
        for ring in &rings[1..] {
            bbox.grow_from_points(ring.points());
        }
        Self { bbox, rings }
    }
}

impl<PointType> GenericPolygon<PointType> {
    /// Returns the bounding box associated to the polygon
    #[inline]
    pub fn bbox(&self) -> &GenericBBox<PointType> {
        &self.bbox
    }

    /// Returns the rings of the polygon
    #[inline]
    pub fn rings(&self) -> &[PolygonRing<PointType>] {
        &self.rings
    }

    /// Returns the ring as index
    ///
    /// # Example
    ///
    /// ```
    /// use shapefile::{polygon, NO_DATA};
    ///
    /// let polygon = polygon!{
    ///     Outer(
    ///         (0.0, 0.0, 0.0, NO_DATA),
    ///         (0.0, 1.0, 0.0, NO_DATA),
    ///         (1.0, 1.0, 0.0, NO_DATA),
    ///         (1.0, 0.0, 0.0, NO_DATA),
    ///     )
    /// };
    ///
    /// assert_eq!( polygon.ring(0).is_some(), true);
    /// assert_eq!(polygon.ring(1), None);
    /// ```
    #[inline]
    pub fn ring(&self, index: usize) -> Option<&PolygonRing<PointType>> {
        self.rings.get(index)
    }

    /// Consumes the shape and returns the rings
    #[inline]
    pub fn into_inner(self) -> Vec<PolygonRing<PointType>> {
        self.rings
    }

    /// Returns the sum of points of all the rings
    #[inline]
    pub fn total_point_count(&self) -> usize {
        self.rings.iter().map(|ring| ring.len()).sum()
    }
}

impl<PointType: HasXY> From<GenericPolyline<PointType>> for GenericPolygon<PointType> {
    fn from(polyline: GenericPolyline<PointType>) -> Self {
        let mut rings = Vec::<PolygonRing<PointType>>::with_capacity(polyline.parts.len());
        for part in polyline.parts {
            rings.push(PolygonRing::from(part))
        }
        Self {
            bbox: polyline.bbox,
            rings,
        }
    }
}

/*
 * Polygon
*/
/// Specialization of the `GenericPolygon` struct to represent a `Polygon` shape
/// (collection of [Point](../point/struct.Point.html))
///
/// Note that, unlike other shapes, `Polygon` doesn't implement the
/// `geo_traits::MultiPolygon` trait directly. Please use [Self::try_into_geo_traits]`.
pub type Polygon = GenericPolygon<Point>;

impl Polygon {
    /// Returns an opaque representation of the polygon that implements the
    /// `geo_traits::MultiPolygon` trait.
    #[cfg(feature = "geo-traits")]
    pub fn try_into_geo_traits(self) -> Result<crate::geo_traits_impl::MultiPolygon, crate::Error> {
        self.try_into()
    }
}

impl fmt::Display for Polygon {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Polygon({} rings)", self.rings.len())
    }
}

impl HasShapeType for Polygon {
    fn shapetype() -> ShapeType {
        ShapeType::Polygon
    }
}

impl ConcreteReadableShape for Polygon {
    fn read_shape_content<T: Read + Seek>(source: &mut T, record_size: i32) -> Result<Self, Error> {
        Polyline::read_shape_content(source, record_size).map(Polygon::from)
    }
}

impl WritableShape for Polygon {
    fn size_in_bytes(&self) -> usize {
        let mut size = 0_usize;
        size += size_of::<f64>() * 4;
        size += size_of::<i32>(); // num parts
        size += size_of::<i32>(); //num points
        size += size_of::<i32>() * self.rings.len();
        size += 2 * size_of::<f64>() * self.total_point_count();
        size
    }

    fn write_to<T: Write>(&self, dest: &mut T) -> Result<(), Error> {
        let parts_iter = self.rings().iter().map(|ring| ring.points());
        let writer = MultiPartShapeWriter::new(&self.bbox, parts_iter, dest);
        writer.write_point_shape()?;
        Ok(())
    }
}

impl EsriShape for Polygon {
    fn x_range(&self) -> [f64; 2] {
        self.bbox.x_range()
    }

    fn y_range(&self) -> [f64; 2] {
        self.bbox.y_range()
    }
}

/*
 * PolygonM
 */

/// Specialization of the `GenericPolygon` struct to represent a `PolygonM` shape
/// (collection of [PointM](../point/struct.PointM.html))
///
/// Note that, unlike other shapes, `PolygonM` doesn't implement the
/// `geo_traits::MultiPolygon` trait directly. Please use [Self::try_into_geo_traits]`.
pub type PolygonM = GenericPolygon<PointM>;

impl PolygonM {
    /// Returns an opaque representation of the polygon that implements the
    /// `geo_traits::MultiPolygonM` trait.
    #[cfg(feature = "geo-traits")]
    pub fn try_into_geo_traits(
        self,
    ) -> Result<crate::geo_traits_impl::MultiPolygonM, crate::Error> {
        self.try_into()
    }
}

impl fmt::Display for PolygonM {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "PolygonM({} rings)", self.rings.len())
    }
}

impl HasShapeType for PolygonM {
    fn shapetype() -> ShapeType {
        ShapeType::PolygonM
    }
}

impl ConcreteReadableShape for PolygonM {
    fn read_shape_content<T: Read + Seek>(source: &mut T, record_size: i32) -> Result<Self, Error> {
        PolylineM::read_shape_content(source, record_size).map(PolygonM::from)
    }
}

impl WritableShape for PolygonM {
    fn size_in_bytes(&self) -> usize {
        let mut size = 0_usize;
        size += size_of::<f64>() * 4;
        size += size_of::<i32>(); // num parts
        size += size_of::<i32>(); //num points
        size += size_of::<i32>() * self.rings.len();
        size += 3 * size_of::<f64>() * self.total_point_count();
        size += 2 * size_of::<f64>();
        size
    }

    fn write_to<T: Write>(&self, dest: &mut T) -> Result<(), Error> {
        let parts_iter = self.rings().iter().map(|ring| ring.points());
        let writer = MultiPartShapeWriter::new(&self.bbox, parts_iter, dest);
        writer.write_point_m_shape()?;
        Ok(())
    }
}

impl EsriShape for PolygonM {
    fn x_range(&self) -> [f64; 2] {
        self.bbox.x_range()
    }

    fn y_range(&self) -> [f64; 2] {
        self.bbox.y_range()
    }

    fn m_range(&self) -> [f64; 2] {
        self.bbox.m_range()
    }
}

/*
 * PolygonZ
 */

/// Specialization of the `GenericPolygon` struct to represent a `PolygonZ` shape
/// (collection of [PointZ](../point/struct.PointZ.html))
///
/// Note that, unlike other shapes, `PolygonZ` doesn't implement the
/// `geo_traits::MultiPolygon` trait directly. Please use [Self::try_into_geo_traits]`.
pub type PolygonZ = GenericPolygon<PointZ>;

impl PolygonZ {
    /// Returns an opaque representation of the polygon that implements the
    /// `geo_traits::MultiPolygonZ` trait.
    #[cfg(feature = "geo-traits")]
    pub fn try_into_geo_traits(
        self,
    ) -> Result<crate::geo_traits_impl::MultiPolygonZ, crate::Error> {
        self.try_into()
    }
}

impl fmt::Display for PolygonZ {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "PolygonZ({} rings)", self.rings.len())
    }
}

impl HasShapeType for PolygonZ {
    fn shapetype() -> ShapeType {
        ShapeType::PolygonZ
    }
}

impl ConcreteReadableShape for PolygonZ {
    fn read_shape_content<T: Read + Seek>(source: &mut T, record_size: i32) -> Result<Self, Error> {
        PolylineZ::read_shape_content(source, record_size).map(PolygonZ::from)
    }
}

impl WritableShape for PolygonZ {
    fn size_in_bytes(&self) -> usize {
        let mut size = 0_usize;
        size += size_of::<f64>() * 4;
        size += size_of::<i32>(); // num parts
        size += size_of::<i32>(); //num points
        size += size_of::<i32>() * self.rings.len();
        size += 4 * size_of::<f64>() * self.total_point_count();
        size += 2 * size_of::<f64>();
        size += 2 * size_of::<f64>();
        size
    }

    fn write_to<T: Write>(&self, dest: &mut T) -> Result<(), Error> {
        let parts_iter = self.rings().iter().map(|ring| ring.points());
        let writer = MultiPartShapeWriter::new(&self.bbox, parts_iter, dest);
        writer.write_point_z_shape()?;
        Ok(())
    }
}

impl EsriShape for PolygonZ {
    fn x_range(&self) -> [f64; 2] {
        self.bbox.x_range()
    }

    fn y_range(&self) -> [f64; 2] {
        self.bbox.y_range()
    }

    fn z_range(&self) -> [f64; 2] {
        self.bbox.z_range()
    }

    fn m_range(&self) -> [f64; 2] {
        self.bbox.m_range()
    }
}

/// Bounding box of a ring.
///
/// Used as a cheap pre-filter before the (more expensive) point-in-ring test.
#[cfg(feature = "geo-types")]
#[derive(Debug, Clone, Copy)]
struct RingBounds {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

#[cfg(feature = "geo-types")]
impl RingBounds {
    fn of<P: HasXY>(points: &[P]) -> Self {
        let mut bounds = RingBounds {
            min_x: f64::INFINITY,
            min_y: f64::INFINITY,
            max_x: f64::NEG_INFINITY,
            max_y: f64::NEG_INFINITY,
        };
        for point in points {
            bounds.min_x = bounds.min_x.min(point.x());
            bounds.min_y = bounds.min_y.min(point.y());
            bounds.max_x = bounds.max_x.max(point.x());
            bounds.max_y = bounds.max_y.max(point.y());
        }
        bounds
    }

    fn contains(&self, other: &RingBounds) -> bool {
        self.min_x <= other.min_x
            && self.max_x >= other.max_x
            && self.min_y <= other.min_y
            && self.max_y >= other.max_y
    }
}

#[cfg(feature = "geo-types")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PointLocation {
    Outside,
    Inside,
    OnBoundary,
}

/// Locate a point relative to a closed ring using a horizontal ray-casting test.
#[cfg(feature = "geo-types")]
fn locate_point_in_ring<P: HasXY>(point: &P, ring: &[P]) -> PointLocation {
    if ring.len() < 3 {
        return PointLocation::Outside;
    }

    let (px, py) = (point.x(), point.y());
    let mut inside = false;
    let mut prev = &ring[ring.len() - 1];
    for cur in ring {
        let (ax, ay) = (prev.x(), prev.y());
        let (bx, by) = (cur.x(), cur.y());

        if point_on_segment(px, py, ax, ay, bx, by) {
            return PointLocation::OnBoundary;
        }

        // Count the crossings of the horizontal ray going towards +x.
        if (ay > py) != (by > py) {
            let crossing_x = ax + (py - ay) * (bx - ax) / (by - ay);
            if px < crossing_x {
                inside = !inside;
            }
        }
        prev = cur;
    }

    if inside {
        PointLocation::Inside
    } else {
        PointLocation::Outside
    }
}

#[cfg(feature = "geo-types")]
fn point_on_segment(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> bool {
    if px < ax.min(bx) || px > ax.max(bx) || py < ay.min(by) || py > ay.max(by) {
        return false;
    }
    let dx = bx - ax;
    let dy = by - ay;
    let cross = dx * (py - ay) - dy * (px - ax);
    let scale = dx.abs().max(dy.abs());
    cross.abs() <= 1e-12 * scale * scale.max(1.0)
}

/// Absolute area of a ring (shoelace formula).
#[cfg(feature = "geo-types")]
fn ring_area<P: HasXY>(ring: &[P]) -> f64 {
    if ring.len() < 3 {
        return 0.0;
    }

    let mut twice_area = 0.0;
    let mut prev = &ring[ring.len() - 1];
    for cur in ring {
        twice_area += prev.x() * cur.y() - cur.x() * prev.y();
        prev = cur;
    }
    (twice_area / 2.0).abs()
}

/// Returns `true` if `inner` lies inside `outer`.
///
/// A hole may touch its polygon at one or more vertices; vertices sitting on
/// the boundary of `outer` are skipped and the first vertex that is strictly
/// inside or outside decides.
#[cfg(feature = "geo-types")]
fn ring_is_inside<P: HasXY>(inner: &[P], outer: &[P]) -> bool {
    for point in inner {
        match locate_point_in_ring(point, outer) {
            PointLocation::Inside => return true,
            PointLocation::Outside => return false,
            PointLocation::OnBoundary => continue,
        }
    }
    // Every vertex of `inner` sits on the boundary of `outer`
    // (for instance two identical rings).
    !inner.is_empty()
}

/// An outer ring paired with the inner rings (holes) it contains.
#[cfg(feature = "geo-types")]
pub(crate) type RingGroup<PointType> = (Vec<PointType>, Vec<Vec<PointType>>);

/// Groups the rings of a shapefile Polygon into `(outer, inners)` pairs.
///
/// A shapefile Polygon record does not say which outer ring a hole belongs to:
/// the winding order only distinguishes outer rings from inner rings. Each
/// inner ring is therefore attached to the smallest outer ring that contains
/// it, rather than to the outer ring that happens to precede it in the record.
#[cfg(feature = "geo-types")]
pub(crate) fn group_rings_by_containment<PointType>(
    rings: Vec<PolygonRing<PointType>>,
) -> Result<Vec<RingGroup<PointType>>, Error>
where
    PointType: HasXY + Copy,
{
    struct OuterRing<PointType> {
        points: Vec<PointType>,
        bounds: RingBounds,
        area: f64,
        inners: Vec<Vec<PointType>>,
    }

    let mut outers: Vec<OuterRing<PointType>> = Vec::new();
    let mut inners: Vec<Vec<PointType>> = Vec::new();

    for ring in rings {
        match ring {
            PolygonRing::Outer(points) => {
                let bounds = RingBounds::of(&points);
                let area = ring_area(&points);
                outers.push(OuterRing {
                    points,
                    bounds,
                    area,
                    inners: Vec::new(),
                });
            }
            PolygonRing::Inner(points) => inners.push(points),
        }
    }

    for inner in inners {
        let inner_bounds = RingBounds::of(&inner);

        let mut container: Option<usize> = None;
        for (index, outer) in outers.iter().enumerate() {
            if !outer.bounds.contains(&inner_bounds) {
                continue;
            }
            if !ring_is_inside(&inner, &outer.points) {
                continue;
            }
            // Several outer rings may contain the hole when polygons are
            // nested (an island in a lake on an island): keep the smallest.
            match container {
                Some(current) if outers[current].area <= outer.area => {}
                _ => container = Some(index),
            }
        }

        match container {
            Some(index) => outers[index].inners.push(inner),
            None => return Err(Error::OrphanedInnerRing),
        }
    }

    Ok(outers
        .into_iter()
        .map(|outer| (outer.points, outer.inners))
        .collect())
}

#[cfg(feature = "geo-types")]
impl HasXY for Coord<f64> {
    fn x(&self) -> f64 {
        self.x
    }

    fn y(&self) -> f64 {
        self.y
    }
}

#[cfg(feature = "geo-types")]
impl<PointType> TryFrom<GenericPolygon<PointType>> for geo_types::MultiPolygon<f64>
where
    PointType: ShrinkablePoint + GrowablePoint + HasXY + Copy,
    geo_types::Coord<f64>: From<PointType>,
{
    type Error = crate::Error;

    fn try_from(p: GenericPolygon<PointType>) -> Result<Self, Self::Error> {
        let polygons = group_rings_by_containment(p.rings)?
            .into_iter()
            .map(|(outer, inners)| {
                let exterior = outer
                    .into_iter()
                    .map(Coord::<f64>::from)
                    .collect::<Vec<Coord<f64>>>();
                let interiors = inners
                    .into_iter()
                    .map(|points| {
                        LineString::from(
                            points
                                .into_iter()
                                .map(Coord::<f64>::from)
                                .collect::<Vec<Coord<f64>>>(),
                        )
                    })
                    .collect::<Vec<LineString<f64>>>();
                geo_types::Polygon::new(LineString::from(exterior), interiors)
            })
            .collect::<Vec<_>>();
        Ok(polygons.into())
    }
}

#[cfg(feature = "geo-types")]
impl<PointType> From<geo_types::Polygon<f64>> for GenericPolygon<PointType>
where
    PointType:
        From<geo_types::Coord<f64>> + GrowablePoint + ShrinkablePoint + PartialEq + HasXY + Copy,
{
    fn from(polygon: geo_types::Polygon<f64>) -> Self {
        let (outer, inners) = polygon.into_inner();
        let mut rings = Vec::<PolygonRing<PointType>>::with_capacity(inners.len() + 1);

        rings.push(PolygonRing::Outer(
            outer.0.into_iter().map(PointType::from).collect(),
        ));
        for inner in inners {
            rings.push(PolygonRing::Inner(
                inner.0.into_iter().map(PointType::from).collect(),
            ));
        }
        Self::with_rings(rings)
    }
}

#[cfg(feature = "geo-types")]
impl<PointType> From<geo_types::MultiPolygon<f64>> for GenericPolygon<PointType>
where
    PointType: HasXY
        + From<geo_types::Coord<f64>>
        + GrowablePoint
        + ShrinkablePoint
        + PartialEq
        + HasXY
        + Copy,
{
    fn from(multi_polygon: geo_types::MultiPolygon<f64>) -> Self {
        let mut all_rings = Vec::<PolygonRing<PointType>>::new();
        for polygon in multi_polygon {
            let mut rings = GenericPolygon::<PointType>::from(polygon).into_inner();
            all_rings.append(&mut rings);
        }
        Self::with_rings(all_rings)
    }
}

#[cfg(test)]
#[cfg(feature = "geo-types")]
mod test_geo_types {
    use super::*;
    #[test]
    fn shapefile_polygon_to_geotypes_polygon() {
        let simple_polygon = Polygon::new(PolygonRing::Outer(vec![
            Point::new(-1.1, -1.01),
            Point::new(-1.2, 1.02),
            Point::new(1.3, 1.03),
            Point::new(1.4, -1.04),
            Point::new(-1.1, -1.01),
        ]));

        let converted_multipolygon =
            geo_types::MultiPolygon::<f64>::try_from(simple_polygon).unwrap();

        let converted_polygon = converted_multipolygon.into_iter().next().unwrap();

        let expected_geotypes_polygon = geo_types::Polygon::new(
            LineString::from(vec![
                (-1.1, -1.01),
                (-1.2, 1.02),
                (1.3, 1.03),
                (1.4, -1.04),
                (-1.1, -1.01),
            ]),
            vec![],
        );

        assert_eq!(converted_polygon, expected_geotypes_polygon);
    }

    #[test]
    fn shapefile_polygon_to_geotypes_polygon_auto_close() {
        let simple_polygon = Polygon::new(PolygonRing::Outer(vec![
            Point::new(-1.1, -1.01),
            Point::new(-1.2, 1.02),
            Point::new(1.3, 1.03),
            Point::new(1.4, -1.04),
        ]));

        let converted_polygon = geo_types::MultiPolygon::<f64>::try_from(simple_polygon).unwrap();

        let converted_polygon = converted_polygon.into_iter().next().unwrap();

        let (geotypes_exterior, _) = converted_polygon.into_inner();

        assert_eq!(
            geotypes_exterior,
            LineString::from(vec![
                (-1.1, -1.01),
                (-1.2, 1.02),
                (1.3, 1.03),
                (1.4, -1.04),
                (-1.1, -1.01)
            ])
        );
    }

    #[test]
    fn geotypes_polygon_to_shapefile_polygon() {
        let geotypes_polygon = geo_types::Polygon::new(
            LineString::from(vec![
                (-1.1, -1.01),
                (-1.2, 1.02),
                (1.3, 1.03),
                (1.4, -1.04),
                (-1.1, -1.01),
            ]),
            vec![],
        );

        let converted_polygon = Polygon::from(geotypes_polygon);

        let expected_polygon = Polygon::new(PolygonRing::Outer(vec![
            Point::new(-1.1, -1.01),
            Point::new(-1.2, 1.02),
            Point::new(1.3, 1.03),
            Point::new(1.4, -1.04),
            Point::new(-1.1, -1.01),
        ]));

        assert_eq!(converted_polygon, expected_polygon);
    }

    #[test]
    fn shapefile_polygon_to_geotypes_polygon_with_inner_ring() {
        let one_ring_polygon = Polygon::with_rings(vec![
            PolygonRing::Outer(vec![
                Point::new(-1.1, -1.01),
                Point::new(-1.2, 1.02),
                Point::new(1.3, 1.03),
                Point::new(1.4, -1.04),
                Point::new(-1.1, -1.01),
            ]),
            PolygonRing::Inner(vec![
                Point::new(-0.51, -0.501),
                Point::new(0.54, -0.504),
                Point::new(0.53, 0.503),
                Point::new(-0.52, 0.502),
                Point::new(-0.51, -0.501),
            ]),
        ]);

        let converted_multipolygon =
            geo_types::MultiPolygon::<f64>::try_from(one_ring_polygon).unwrap();

        let converted_polygon = converted_multipolygon.into_iter().next().unwrap();

        let expected_geotypes_polygon = geo_types::Polygon::new(
            LineString::from(vec![
                (-1.1, -1.01),
                (-1.2, 1.02),
                (1.3, 1.03),
                (1.4, -1.04),
                (-1.1, -1.01),
            ]),
            vec![LineString::from(vec![
                (-0.51, -0.501),
                (0.54, -0.504),
                (0.53, 0.503),
                (-0.52, 0.502),
                (-0.51, -0.501),
            ])],
        );

        assert_eq!(converted_polygon, expected_geotypes_polygon);
    }

    #[test]
    fn geotypes_polygon_to_shapefile_polygon_inner_ring() {
        let geotypes_polygon = geo_types::Polygon::new(
            LineString::from(vec![
                (-1.1, -1.01),
                (-1.2, 1.02),
                (1.3, 1.03),
                (1.4, -1.04),
                (-1.1, -1.01),
            ]),
            vec![LineString::from(vec![
                (-0.51, -0.501),
                (-0.52, 0.502),
                (0.53, 0.503),
                (0.54, -0.504),
                (-0.51, -0.501),
            ])],
        );

        let converted_polygon = Polygon::from(geotypes_polygon);

        let expected_polygon = Polygon::with_rings(vec![
            PolygonRing::Outer(vec![
                Point::new(-1.1, -1.01),
                Point::new(-1.2, 1.02),
                Point::new(1.3, 1.03),
                Point::new(1.4, -1.04),
                Point::new(-1.1, -1.01),
            ]),
            PolygonRing::Inner(vec![
                Point::new(-0.51, -0.501),
                Point::new(0.54, -0.504),
                Point::new(0.53, 0.503),
                Point::new(-0.52, 0.502),
                Point::new(-0.51, -0.501),
            ]),
        ]);

        assert_eq!(converted_polygon, expected_polygon);
    }

    fn square(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Vec<Point> {
        vec![
            Point::new(min_x, min_y),
            Point::new(min_x, max_y),
            Point::new(max_x, max_y),
            Point::new(max_x, min_y),
            Point::new(min_x, min_y),
        ]
    }

    fn expected_ring(points: &[Point], variant: RingType) -> Vec<Coord<f64>> {
        let mut ring = match variant {
            RingType::OuterRing => PolygonRing::Outer(points.to_vec()),
            RingType::InnerRing => PolygonRing::Inner(points.to_vec()),
        };
        ring.close_and_reorder();
        ring.points()
            .iter()
            .map(|point| Coord::<f64>::from(*point))
            .collect()
    }

    #[test]
    fn inner_ring_is_attached_to_the_outer_ring_containing_it() {
        // Two disjoint outer rings followed by a hole that lies inside the
        // first one. Attaching the hole to whatever outer ring was seen last
        // would put it inside the disjoint square B.
        let outer_a = square(-10.0, -10.0, 10.0, 10.0);
        let outer_b = square(20.0, 0.0, 21.0, 1.0);
        let hole = square(-1.0, -1.0, 1.0, 1.0);

        let polygon = Polygon::with_rings(vec![
            PolygonRing::Outer(outer_a.clone()),
            PolygonRing::Outer(outer_b.clone()),
            PolygonRing::Inner(hole.clone()),
        ]);

        let converted = geo_types::MultiPolygon::<f64>::try_from(polygon).unwrap();
        assert_eq!(converted.0.len(), 2);

        let expected_a = geo_types::Polygon::new(
            LineString::from(expected_ring(&outer_a, RingType::OuterRing)),
            vec![LineString::from(expected_ring(&hole, RingType::InnerRing))],
        );
        let expected_b = geo_types::Polygon::new(
            LineString::from(expected_ring(&outer_b, RingType::OuterRing)),
            vec![],
        );

        assert_eq!(converted.0[0], expected_a);
        assert_eq!(converted.0[1], expected_b);
    }

    #[test]
    fn inner_ring_is_attached_to_the_smallest_containing_outer_ring() {
        // An island (outer_b) in a lake (lake) on an island (outer_a), with a
        // pond (pond) inside the island: each hole must go to the innermost
        // outer ring that contains it.
        let outer_a = square(-100.0, -100.0, 100.0, 100.0);
        let outer_b = square(10.0, 10.0, 20.0, 20.0);
        let lake = square(-50.0, -50.0, 50.0, 50.0);
        let pond = square(12.0, 12.0, 18.0, 18.0);

        let polygon = Polygon::with_rings(vec![
            PolygonRing::Outer(outer_a.clone()),
            PolygonRing::Outer(outer_b.clone()),
            PolygonRing::Inner(lake.clone()),
            PolygonRing::Inner(pond.clone()),
        ]);

        let converted = geo_types::MultiPolygon::<f64>::try_from(polygon).unwrap();
        assert_eq!(converted.0.len(), 2);

        let expected_a = geo_types::Polygon::new(
            LineString::from(expected_ring(&outer_a, RingType::OuterRing)),
            vec![LineString::from(expected_ring(&lake, RingType::InnerRing))],
        );
        let expected_b = geo_types::Polygon::new(
            LineString::from(expected_ring(&outer_b, RingType::OuterRing)),
            vec![LineString::from(expected_ring(&pond, RingType::InnerRing))],
        );

        assert_eq!(converted.0[0], expected_a);
        assert_eq!(converted.0[1], expected_b);
    }

    #[test]
    fn inner_ring_touching_the_outer_ring_at_a_vertex_is_attached() {
        // The hole shares a vertex with the outer ring: being on the boundary
        // must not count as being outside.
        let outer = square(0.0, 0.0, 10.0, 10.0);
        let hole = vec![
            Point::new(10.0, 10.0),
            Point::new(4.0, 10.0),
            Point::new(4.0, 4.0),
            Point::new(10.0, 4.0),
            Point::new(10.0, 10.0),
        ];

        let polygon = Polygon::with_rings(vec![
            PolygonRing::Outer(outer.clone()),
            PolygonRing::Inner(hole.clone()),
        ]);

        let converted = geo_types::MultiPolygon::<f64>::try_from(polygon).unwrap();
        assert_eq!(converted.0.len(), 1);
        assert_eq!(converted.0[0].interiors().len(), 1);
        assert_eq!(
            converted.0[0].interiors()[0],
            LineString::from(expected_ring(&hole, RingType::InnerRing))
        );
    }

    #[test]
    fn inner_ring_not_contained_by_any_outer_ring_is_an_error() {
        let outer = square(0.0, 0.0, 10.0, 10.0);
        let orphan = square(20.0, 20.0, 25.0, 25.0);

        let polygon =
            Polygon::with_rings(vec![PolygonRing::Outer(outer), PolygonRing::Inner(orphan)]);

        let error = geo_types::MultiPolygon::<f64>::try_from(polygon).unwrap_err();
        assert!(matches!(error, crate::Error::OrphanedInnerRing));
    }

    #[test]
    fn inner_ring_before_its_outer_ring_is_still_attached() {
        // Ring order in a record is not guaranteed; an inner ring listed
        // before its outer ring should still find its container.
        let outer = square(0.0, 0.0, 10.0, 10.0);
        let hole = square(2.0, 2.0, 8.0, 8.0);

        let polygon = Polygon::with_rings(vec![
            PolygonRing::Inner(hole.clone()),
            PolygonRing::Outer(outer.clone()),
        ]);

        let converted = geo_types::MultiPolygon::<f64>::try_from(polygon).unwrap();
        assert_eq!(converted.0.len(), 1);
        assert_eq!(converted.0[0].interiors().len(), 1);
        assert_eq!(
            converted.0[0].exterior(),
            &LineString::from(expected_ring(&outer, RingType::OuterRing))
        );
        assert_eq!(
            converted.0[0].interiors()[0],
            LineString::from(expected_ring(&hole, RingType::InnerRing))
        );
    }
}
