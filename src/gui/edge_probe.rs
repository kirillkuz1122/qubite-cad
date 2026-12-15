//! Ephemeral Part edge inspection for a native box or a geometrically
//! verified rectangular extrusion. The actual B-rep edges are straight;
//! tessellation is used only as a visibility test.

use std::collections::{BTreeMap, HashMap};

use cadrum::{DVec3, Edge};
use glam::{Vec3, Vec4};

use crate::topology::{EdgePick, TopologySnapshot, located_prism::LocatedPrism};

use super::*;

const MAX_EDGES: usize = 12;
pub(super) const MAX_TRIANGLES: usize = 128;
const MAX_CANDIDATES: usize = 8;
const PICK_RADIUS: f32 = 7.0;
const AMBIGUOUS_RADIUS: f32 = 1.0;

pub(super) fn supports_part(part: &Part) -> bool {
    let mut features = part.features[..part.built_count()]
        .iter()
        .filter(|f| f.enabled);
    let Some(feature) = features.next() else {
        return false;
    };
    if features.next().is_some() {
        return false;
    }
    // Only the native Box uses the legacy raw-tag adjacency path.
    // Rectangular extrusions may share cap TShape IDs and therefore use
    // the separately verified located constructor.
    matches!(
        &feature.kind,
        FeatureKind::Box {
            mode: Mode::Add,
            ..
        }
    )
}

pub(super) struct EdgeProbe {
    edges: Vec<Segment>,
}

struct Segment {
    pick: EdgePick,
    endpoints: [Vec3; 2],
    adjacent_faces: u64,
}

#[derive(Clone, Copy)]
pub(super) struct EdgeDetails {
    pub(super) length: f64,
    pub(super) point: [f32; 3],
}

#[derive(Clone, Copy)]
struct Candidate {
    index: usize,
    distance: f32,
    screen: egui::Pos2,
    world: Vec3,
}

impl EdgeProbe {
    pub(super) fn new(snapshot: &TopologySnapshot, slots: &HashMap<u64, u32>) -> Option<Self> {
        if slots.len() > u64::BITS as usize || slots.values().any(|slot| *slot >= u64::BITS) {
            return None;
        }
        let mut edges = Vec::new();
        let mut indices = BTreeMap::new();
        for (pick, edge) in snapshot.edges() {
            if edges.len() == MAX_EDGES || indices.insert(edge.id(), edges.len()).is_some() {
                return None;
            }
            edges.push(Segment::new(pick, edge, 0)?);
        }
        if edges.is_empty() {
            return None;
        }
        for (_, face) in snapshot.faces() {
            let bit = 1u64 << slots.get(&face.id()).copied()?;
            for edge in face.iter_edge() {
                edges[*indices.get(&edge.id())?].adjacent_faces |= bit;
            }
        }
        edges
            .iter()
            .all(|edge| edge.adjacent_faces != 0)
            .then_some(Self { edges })
    }

    pub(super) fn from_located(prism: &LocatedPrism) -> Option<Self> {
        let edges = prism
            .edge_boundaries()
            .map(|(pick, adjacent)| {
                let edge = prism.snapshot().resolve_edge(&pick).ok()?;
                Segment::new(pick, edge, adjacent)
            })
            .collect::<Option<Vec<_>>>()?;
        (edges.len() == MAX_EDGES).then_some(Self { edges })
    }

    pub(super) fn pick(
        &self,
        snapshot: &TopologySnapshot,
        camera: Camera,
        rect: egui::Rect,
        aspect: f32,
        click: egui::Pos2,
        mut visible: impl FnMut(egui::Pos2, Vec3, u64) -> bool,
    ) -> Option<EdgeDetails> {
        if !rect.contains(click) {
            return None;
        }
        let matrix = camera.view_proj(aspect);
        let mut near = [None; MAX_CANDIDATES];
        let mut count = 0;
        for (index, edge) in self.edges.iter().enumerate() {
            let [a, b] = edge.endpoints;
            let ca = matrix * a.extend(1.0);
            let cb = matrix * b.extend(1.0);
            let Some([sa, sb]) = screen(ca, rect).zip(screen(cb, rect)).map(|(a, b)| [a, b]) else {
                continue;
            };
            let delta = sb - sa;
            let span = delta.length_sq();
            if span < 1.0 || !span.is_finite() {
                continue;
            }
            let t = ((click - sa).dot(delta) / span).clamp(0.0, 1.0);
            let screen = sa + delta * t;
            let distance = click.distance(screen);
            if distance > PICK_RADIUS || !rect.contains(screen) {
                continue;
            }
            if count == MAX_CANDIDATES {
                return None;
            }
            // Screen position interpolates w; recover the original line parameter.
            let param = (t * ca.w) / ((1.0 - t) * cb.w + t * ca.w);
            near[count] = Some(Candidate {
                index,
                distance,
                screen,
                world: a.lerp(b, param),
            });
            count += 1;
        }

        let mut best: Option<Candidate> = None;
        let mut another = f32::INFINITY;
        for candidate in near.into_iter().flatten() {
            let edge = &self.edges[candidate.index];
            if !visible(candidate.screen, candidate.world, edge.adjacent_faces) {
                continue;
            }
            if best.is_none_or(|b| candidate.distance < b.distance) {
                if let Some(b) = best.replace(candidate) {
                    another = another.min(b.distance);
                }
            } else {
                another = another.min(candidate.distance);
            }
        }
        let hit = best?;
        if another - hit.distance <= AMBIGUOUS_RADIUS {
            return None;
        }
        let edge = snapshot.resolve_edge(&self.edges[hit.index].pick).ok()?;
        let length = edge.start_point().distance(edge.end_point());
        (length.is_finite() && length > 0.0).then_some(EdgeDetails {
            length,
            point: hit.world.to_array(),
        })
    }
}

impl Segment {
    fn new(pick: EdgePick, edge: &Edge, adjacent_faces: u64) -> Option<Self> {
        let endpoints = [edge.start_point(), edge.end_point()].map(to_vec3);
        (endpoints.iter().all(|p| p.is_finite()) && endpoints[0] != endpoints[1]).then_some(Self {
            pick,
            endpoints,
            adjacent_faces,
        })
    }
}

fn to_vec3(point: DVec3) -> Vec3 {
    Vec3::from_array(point.to_array().map(|x| x as f32))
}

fn screen(p: Vec4, rect: egui::Rect) -> Option<egui::Pos2> {
    if !p.is_finite() || p.w <= 0.0 || p.z < 0.0 || p.z > p.w {
        return None;
    }
    Some(egui::pos2(
        rect.center().x + p.x / p.w * rect.width() * 0.5,
        rect.center().y - p.y / p.w * rect.height() * 0.5,
    ))
}
