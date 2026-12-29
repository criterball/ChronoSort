//! Put faces into groups of one person each, using more than likeness: two faces in one photo are two people, and
//! faces that clearly belong to different people the user has named stay apart. This is what keeps children (who
//! look alike to every face model) from ending up in one group. Pairs of groups that are nearly alike enough are
//! not joined but reported, so the user can be asked.
//!
//! How alike a face and a group are is the mean over all the group's faces, not the likeness to its "average face":
//! the average of many children is a typical child that every child looks like, so one group swallowed nearly all
//! (measured on 82 people of the FG-NET set, 2026-12-23; examples/compare.rs).

use crate::similarity;
use std::collections::HashSet;

/// What is known about a face besides its looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clue {
    /// Which photo it is in (any number, the same for all faces of a photo).
    pub photo: usize,
    /// The named person it clearly is, if any.
    pub who: Option<i64>,
}

/// What the user said about pairs of faces.
#[derive(Debug, Default, Clone)]
pub struct Answers {
    /// Different people: never in one group.
    pub apart: Vec<(usize, usize)>,
    /// The same person: in one group, however little alike they look.
    pub together: Vec<(usize, usize)>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Grouping {
    /// Indices of the faces, largest group first.
    pub groups: Vec<Vec<usize>>,
    /// Pairs of groups (indices into `groups`) that may be the same person, most alike first.
    pub maybe: Vec<(usize, usize, f32)>,
}

/// How alike a face and a group (or two groups) must be to go together, and from where on it is worth asking.
/// Measured for SFace on FG-NET: at 0.5, 7 % of the pairs in children's groups are wrong (none for adults).
pub const JOIN: f32 = 0.5;
pub const ASK: f32 = 0.42;
/// The same for photos of young children. Aged 2 to 5, different children look alike six times as often as aged 6 to
/// 12; with these limits the wrong pairs in their groups go from 40 % to 7 %, for more groups and more questions.
pub const JOIN_YOUNG: f32 = 0.6;
pub const ASK_YOUNG: f32 = 0.5;

/// Most questions asked after one search.
const MAX_MAYBE: usize = 24;
/// A face moves to another group only when it fits there clearly better.
const MOVE: f32 = 0.02;
/// This much less alike is enough for two faces that clearly are the same named person.
const NAMED: f32 = 0.1;

#[derive(Default)]
struct Group {
    faces: Vec<usize>,
    sum: Vec<f32>,
    centre: Vec<f32>,
    photos: HashSet<usize>,
    who: Option<i64>,
    /// Faces the user said are someone else than a face in here.
    foes: HashSet<usize>,
}

impl Group {
    fn recentre(&mut self) {
        // Not made unit length on purpose: a product with this mean is the mean of the products with its faces.
        let n = self.faces.len().max(1) as f32;
        self.centre = self.sum.iter().map(|x| x / n).collect();
    }
    fn add(&mut self, i: usize, e: &[f32], c: Clue, foes: &[usize]) {
        self.foes.extend(foes);
        self.sum.resize(e.len(), 0.0);
        self.sum.iter_mut().zip(e).for_each(|(a, b)| *a += b);
        self.faces.push(i);
        self.photos.insert(c.photo);
        self.who = self.who.or(c.who);
        self.recentre();
    }
    fn remove(&mut self, i: usize, embs: &[Vec<f32>], clues: &[Clue], foes: &[Vec<usize>]) {
        self.faces.retain(|&f| f != i);
        self.sum.iter_mut().zip(&embs[i]).for_each(|(a, b)| *a -= b);
        self.photos.remove(&clues[i].photo);
        self.foes = self.faces.iter().flat_map(|&f| foes[f].iter().copied()).collect();
        self.who = self.faces.iter().find_map(|&f| clues[f].who);
        self.recentre();
    }
    fn takes(&self, i: usize, c: Clue) -> bool {
        !self.foes.contains(&i)
            && !self.photos.contains(&c.photo)
            && (self.who.is_none() || c.who.is_none() || self.who == c.who)
    }
    fn takes_all(&self, o: &Group) -> bool {
        (self.who.is_none() || o.who.is_none() || self.who == o.who)
            && self.photos.is_disjoint(&o.photos)
            && !o.faces.iter().any(|f| self.foes.contains(f))
    }
}

fn best(groups: &[Group], i: usize, e: &[f32], c: Clue) -> Option<(usize, f32)> {
    groups
        .iter()
        .enumerate()
        .filter(|(_, g)| !g.faces.is_empty() && g.takes(i, c))
        .map(|(k, g)| (k, similarity(e, &g.centre)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
}

/// Pairs of groups at least `from` alike that nothing speaks against, most alike first.
fn pairs(groups: &[Group], from: f32) -> Vec<(usize, usize, f32)> {
    let mut v = vec![];
    for a in 0..groups.len() {
        for b in a + 1..groups.len() {
            let s = similarity(&groups[a].centre, &groups[b].centre);
            if s >= from && groups[a].takes_all(&groups[b]) {
                v.push((a, b, s));
            }
        }
    }
    v.sort_by(|x, y| y.2.total_cmp(&x.2).then((x.0, x.1).cmp(&(y.0, y.1))));
    v
}

/// `join`: how alike a face must be to a group (mean over its faces) to join it, and two groups to become one.
/// `ask`: groups from this alike (but not joined) are reported in `maybe`. The same input gives the same groups.
pub fn group(embs: &[Vec<f32>], clues: &[Clue], join: f32, ask: f32) -> Grouping {
    group_with(embs, clues, &Answers::default(), join, ask)
}

/// [`group`], keeping to what the user already said.
pub fn group_with(embs: &[Vec<f32>], clues: &[Clue], said: &Answers, join: f32, ask: f32) -> Grouping {
    let mut foes = vec![vec![]; embs.len()];
    for &(a, b) in &said.apart {
        foes[a].push(b);
        foes[b].push(a);
    }
    // Faces that say the most come first: known people, then photos with several people (they start separate groups).
    let mut in_photo = std::collections::HashMap::<usize, usize>::new();
    clues.iter().for_each(|c| *in_photo.entry(c.photo).or_default() += 1);
    let mut order: Vec<usize> = (0..embs.len()).collect();
    order.sort_by_key(|&i| (clues[i].who.is_none(), std::cmp::Reverse(in_photo[&clues[i].photo]), i));

    let mut groups: Vec<Group> = vec![];
    for i in order {
        // Faces that clearly are the same named person go together with less: the user confirms them in one go.
        let theirs = groups.iter().position(|g| {
            clues[i].who.is_some()
                && g.who == clues[i].who
                && g.takes(i, clues[i])
                && similarity(&embs[i], &g.centre) >= join - NAMED
        });
        if let Some(k) = theirs {
            groups[k].add(i, &embs[i], clues[i], &foes[i]);
            continue;
        }
        let k = match best(&groups, i, &embs[i], clues[i]) {
            Some((k, s)) if s >= join => k,
            _ => {
                groups.push(Group::default());
                groups.len() - 1
            }
        };
        groups[k].add(i, &embs[i], clues[i], &foes[i]);
    }
    for _ in 0..3 {
        // Join groups, most alike first; the averages change, so look again until nothing joins.
        loop {
            let mut touched = HashSet::new();
            for (a, b, _) in pairs(&groups, join) {
                if touched.contains(&a) || touched.contains(&b) {
                    continue;
                }
                touched.extend([a, b]);
                for i in std::mem::take(&mut groups[b]).faces {
                    groups[a].add(i, &embs[i], clues[i], &foes[i]);
                }
            }
            groups.retain(|g| !g.faces.is_empty());
            if touched.is_empty() {
                break;
            }
        }
        // With the averages settled, a face may fit better elsewhere.
        let mut moved = false;
        for k in 0..groups.len() {
            for i in groups[k].faces.clone() {
                if groups[k].faces.len() < 2 {
                    break;
                }
                groups[k].remove(i, embs, clues, &foes);
                let own = similarity(&embs[i], &groups[k].centre);
                let to = match best(&groups, i, &embs[i], clues[i]) {
                    Some((b, s)) if b != k && s >= join && s > own + MOVE => b,
                    _ => k,
                };
                moved |= to != k;
                groups[to].add(i, &embs[i], clues[i], &foes[i]);
            }
        }
        if !moved {
            break;
        }
    }
    for &(a, b) in &said.together {
        let of = |f: usize| groups.iter().position(|g| g.faces.contains(&f));
        if let (Some(x), Some(y)) = (of(a), of(b))
            && x != y
        {
            for i in std::mem::take(&mut groups[y]).faces {
                groups[x].add(i, &embs[i], clues[i], &foes[i]);
            }
            groups.remove(y);
        }
    }
    groups.iter_mut().for_each(|g| g.faces.sort_unstable());
    groups.sort_by(|x, y| y.faces.len().cmp(&x.faces.len()).then(x.faces[0].cmp(&y.faces[0])));
    let mut maybe = pairs(&groups, ask);
    maybe.truncate(MAX_MAYBE);
    Grouping { groups: groups.into_iter().map(|g| g.faces).collect(), maybe }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A face pointing `deg` degrees round: two faces are as alike as the cosine of the angle between them.
    fn at(deg: f32) -> Vec<f32> {
        vec![deg.to_radians().cos(), deg.to_radians().sin()]
    }
    fn in_photo(photo: usize) -> Clue {
        Clue { photo, who: None }
    }

    /// Two alike children: seen together once, and that keeps all their other photos apart too.
    #[test]
    fn two_faces_in_one_photo_are_two_people() {
        let embs = [at(0.0), at(3.0), at(30.0), at(1.0), at(31.0), at(29.0)];
        let apart: Vec<Clue> = (0..6).map(in_photo).collect();
        assert_eq!(group(&embs, &apart, 0.8, 0.8).groups.len(), 1, "by looks alone they are one person");
        let together = [0, 1, 2, 3, 3, 4].map(in_photo);
        assert_eq!(group(&embs, &together, 0.8, 0.8).groups, [vec![0, 1, 3], vec![2, 4, 5]]);
    }

    #[test]
    fn named_people_stay_apart() {
        let embs = [at(0.0), at(20.0), at(1.0), at(19.0)];
        let mut clues: Vec<Clue> = (0..4).map(in_photo).collect();
        (clues[0].who, clues[1].who) = (Some(1), Some(2));
        let g = group(&embs, &clues, 0.8, 0.8);
        assert_eq!(g.groups, [vec![0, 2], vec![1, 3]]);
        assert!(g.maybe.is_empty(), "no question about people the user already told apart");
        // Too different to go together by looks, but both clearly the same person.
        let mut same = [in_photo(0), in_photo(1)];
        assert_eq!(group(&[at(0.0), at(42.0)], &same, 0.8, 0.8).groups.len(), 2);
        same.iter_mut().for_each(|c| c.who = Some(1));
        assert_eq!(group(&[at(0.0), at(42.0)], &same, 0.8, 0.8).groups.len(), 1);
    }

    #[test]
    fn what_the_user_said_counts() {
        let embs = [at(0.0), at(1.0), at(2.0), at(80.0)];
        let clues: Vec<Clue> = (0..4).map(in_photo).collect();
        let said = Answers { apart: vec![(0, 2), (1, 2)], together: vec![(2, 3)] };
        let g = group_with(&embs, &clues, &said, 0.8, 0.6);
        assert_eq!(g.groups, [vec![0, 1], vec![2, 3]]);
        assert!(g.maybe.is_empty(), "not asked again");
    }

    #[test]
    fn a_close_call_is_a_question() {
        let embs = [at(0.0), at(2.0), at(50.0), at(52.0)];
        let clues: Vec<Clue> = (0..4).map(in_photo).collect();
        let g = group(&embs, &clues, 0.8, 0.6);
        assert_eq!(g.groups, [vec![0, 1], vec![2, 3]]);
        assert_eq!(g.maybe.len(), 1);
        assert_eq!((g.maybe[0].0, g.maybe[0].1), (0, 1));
        assert!(group(&[], &[], 0.8, 0.6).groups.is_empty());
    }
}
