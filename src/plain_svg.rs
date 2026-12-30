// SPDX-License-Identifier: GPL-3.0-only
//! Whether a drawing (SVG) is simple enough to be shown as a small picture or an icon (the same file in every Ctrl app that
//! does so: ~/ctrl-tools/linux-shared/plain_svg.rs).
//!
//! A drawing of a few kilobytes can be made so that the system's reader for drawings is never done with it: it keeps a
//! processor core busy until the app is closed. Icons are simple. So only what is surely simple goes to the reader, and
//! whatever this isn't sure about doesn't.

/// The most bytes, elements, elements inside each other.
const BYTES: usize = 200_000;
const ELEMENTS: usize = 3_000;
const DEEP: usize = 32;
/// The most of these each, as they repeat what they point at: clipPath, use, clip-path=.
const REPEATS: usize = 8;
/// The most see-through groups: each is a picture of its own while it is drawn.
const LAYERS: usize = 32;
/// The most colour gradients.
const GRADIENTS: usize = 200;
/// The widest and highest a drawing may say it is.
const SIDE: f64 = 2_048.0;
/// A small drawing is shown at about this size.
const SHOWN: f64 = 192.0;
/// The farthest any part of a drawing may lie, in points of the picture. The reader counts to eight million; near that it is
/// never done.
const FAR: f64 = 2_000_000.0;
/// The most that may point at each other one after another.
const CHAIN: usize = 32;
/// The most seconds the worst drawing with the same numbers takes on one core of a PC (see [Cost]); an icon takes a hundredth.
const SECONDS: f64 = 0.75;

/// What an icon is made of. Everything else could cost much, or isn't needed: masks, filters, patterns, markers, pictures and
/// web pages inside, text (it needs fonts), animations.
const KNOWN: [&str; 20] = [
    "svg", "g", "path", "rect", "circle", "ellipse", "line", "polyline", "polygon", "defs", "title", "desc", "metadata", "lineargradient", "radialgradient", "stop",
    "clippath", "use", "symbol", "style",
];

/// What drawing it can cost at the very most, in seconds: measured with the worst drawings that could be made (30 Dec 2026,
/// librsvg on one core), not what this one takes.
#[derive(Default)]
struct Cost {
    /// Shapes, and all elements; "use" doubles whatever is drawn, each time.
    shapes: f64,
    elements: f64,
    uses: i32,
    /// Lines and curves: a long path crosses itself, so twice as long is almost three times as slow.
    paths: f64,
    /// What stands in a clipPath is worked out again for each shape it cuts.
    cuts: f64,
    sheet: f64,
    stops: f64,
    /// The largest line, curve or width of a line, in points of the picture.
    large: f64,
}

impl Cost {
    fn seconds(&self, w: f64, h: f64) -> f64 {
        // A curve is drawn in more steps the larger it is, also where that is outside the picture (ten thousand times as
        // large: 15 times as slow).
        let side = w.max(h);
        let steps = (side / 1024.0).sqrt() * (self.large / side).max(1.0).powf(0.3);
        // (Something cut costs as much on a small picture.)
        let path = 1.2e-6 * if self.cuts > 0.0 { 1.3 * steps.max(1.0) } else { steps };
        // (A circle outside the picture is drawn too. Colours that change cost the more the larger it is shown.)
        let shape = 4e-5 * (self.large / side).max(1.0).powf(0.45) + 1.1e-8 * (w * h + w.max(SHOWN) * h.max(SHOWN) * self.stops / 100.0) + self.cuts * path;
        2f64.powi(self.uses) * (self.shapes * shape + self.paths * path) + self.elements * 1e-4 * (1.0 + self.sheet / 5000.0)
    }
}

/// How much larger what stands here is drawn, and how far that moves it.
#[derive(Clone, Copy)]
struct At {
    scale: f64,
    away: f64,
}

impl At {
    /// None when it is too large to count with: a scale of 0 after that would hide it.
    fn known(self) -> Option<At> {
        (self.scale.is_finite() && self.away.is_finite()).then_some(self)
    }

    /// This, inside [outer].
    fn inside(self, outer: At) -> At {
        At { scale: self.scale * outer.scale, away: self.away * outer.scale + outer.away }
    }
}

/// Where everything of a drawing lies: how large it gets isn't seen in how long it is written.
#[derive(Default)]
struct Reach {
    /// For each element open now: where it is, and where at most when a "use" shows it or a part around it (what stands
    /// farther out doesn't count then), and in how many view boxes of its own.
    open: Vec<(At, At, usize)>,
    /// The farthest point, the largest line and the largest scale: as they stand, and as a "use" may show them.
    here: [f64; 3],
    used: [f64; 3],
    /// All "use" together, one inside the other.
    uses: Option<At>,
    /// The widest line, and the largest number in a sheet: they may be for any element.
    line: f64,
    sheet: f64,
    /// The widest or highest side of anything with a view box, and how many of those stand in each other.
    side: f64,
    boxes: usize,
    percent: bool,
}

impl Reach {
    fn element(&mut self, local: &str, a: &[(&str, &str)], closed: bool) -> Option<()> {
        let one = At { scale: 1.0, away: 0.0 };
        let (here, most, boxes) = self.open.last().copied().unwrap_or((one, one, 0));
        let of = |name: &str| a.iter().find(|(n, _)| *n == name).map(|(_, v)| v.trim());
        let mut own = one;
        if let Some(v) = of("transform") {
            own = transform(v)?;
        }
        // (Parts of what it cuts, however large that is.)
        if a.iter().any(|(n, v)| n.eq_ignore_ascii_case("clipPathUnits") && v.trim() != "userSpaceOnUse") {
            return None;
        }
        let (mut max, mut sum) = (0f64, 0f64);
        for (n, v) in a {
            match n.to_ascii_lowercase().as_str() {
                "d" => {
                    let (m, s) = path(v)?;
                    (max, sum) = (max.max(m), sum + s);
                }
                "points" => {
                    for x in v.split([' ', ',', '\t', '\r', '\n']).filter(|x| !x.is_empty()) {
                        max = max.max(number(x)?);
                    }
                }
                "x" | "y" | "width" | "height" | "r" | "rx" | "ry" | "cx" | "cy" | "x1" | "y1" | "x2" | "y2" if !local.ends_with("gradient") && !["stop", "style", "title", "desc", "metadata"].contains(&local) => {
                    // (The drawing's own size is looked at in size().)
                    if !self.open.is_empty() {
                        let v = self.length(v)?;
                        (max, sum) = (max.max(v), sum + v);
                        if ["svg", "use", "symbol"].contains(&local) && ["width", "height"].contains(n) {
                            self.side = self.side.max(v);
                        }
                    }
                }
                "stroke-width" => self.line = self.line.max(self.length(v)?),
                "style" => {
                    let (shape, line) = self.sizes(v)?;
                    (max, sum) = (max.max(shape), sum + 4.0 * shape);
                    self.line = self.line.max(line);
                }
                _ => (),
            }
        }
        let mut boxes = boxes;
        if let Some(b) = of("viewBox").filter(|_| !self.open.is_empty() && ["svg", "symbol"].contains(&local)) {
            // As large as its place, which may be said where it is used: counted at the end.
            let b = b.split([' ', ',', '\t', '\r', '\n']).filter(|x| !x.is_empty()).map(number).collect::<Option<Vec<_>>>()?;
            let small = b.get(2)?.min(*b.get(3)?);
            if small <= 0.0 {
                return None;
            }
            let inner = At { scale: 1.0 / small, away: (b[0] + b[1]) / small };
            // (Moved by its x and y before that.)
            own = inner.inside(At { scale: 1.0, away: sum }).inside(own);
            boxes += 1;
            self.boxes = self.boxes.max(boxes);
        }
        let own = own.known()?;
        let (at, most) = (own.inside(here).known()?, own.inside(At { scale: most.scale.max(1.0), away: most.away }).known()?);
        if local == "use" {
            let u = At { scale: most.scale.max(1.0), away: most.away + sum * most.scale };
            self.uses = Some(self.uses.map_or(u, |o| At { scale: o.scale * u.scale, away: o.away * u.scale.max(1.0) + u.away * o.scale }).known()?);
        }
        for (r, a) in [(&mut self.here, at), (&mut self.used, most)] {
            *r = [r[0].max((max + sum) * a.scale + a.away), r[1].max(max * a.scale), r[2].max(a.scale)];
        }
        if !closed {
            self.open.push((at, most, boxes));
        }
        Some(())
    }

    /// A length in points of its own, without its sign. None when that can't be told.
    fn length(&mut self, v: &str) -> Option<f64> {
        let v = v.trim().trim_end_matches("!important").trim_end().to_ascii_lowercase();
        if v.is_empty() || ["auto", "none", "inherit", "initial"].contains(&v.as_str()) {
            return Some(0.0);
        }
        for (unit, by) in [("px", 1.0), ("pt", 4.0 / 3.0), ("pc", 16.0), ("mm", 96.0 / 25.4), ("cm", 96.0 / 2.54), ("in", 96.0)] {
            if let Some(v) = v.strip_suffix(unit) {
                return Some(number(v.trim())? * by);
            }
        }
        if let Some(v) = v.strip_suffix('%') {
            self.percent = true;
            return number(v.trim()).filter(|v| *v <= 200.0).map(|_| 0.0);
        }
        number(&v)
    }

    fn of_sheet(&mut self, s: &str) -> Option<()> {
        let (shape, line) = self.sizes(s)?;
        (self.sheet, self.line) = (self.sheet.max(shape), self.line.max(line));
        Some(())
    }

    /// The largest size and the widest line a style sets, whatever it is for.
    fn sizes(&mut self, s: &str) -> Option<(f64, f64)> {
        let (mut shape, mut line) = (0f64, 0f64);
        for x in s.split([';', '{', '}']) {
            let Some((n, v)) = x.split_once(':') else { continue };
            match n.trim().to_ascii_lowercase().as_str() {
                "stroke-width" => line = line.max(self.length(v)?),
                "x" | "y" | "width" | "height" | "r" | "rx" | "ry" | "cx" | "cy" => shape = shape.max(self.length(v)?),
                "d" => return None,
                // (Written there it could be for any element.)
                "transform" | "scale" | "zoom" if v.trim() != "none" => return None,
                _ => (),
            }
        }
        Some((shape, line))
    }

    /// The largest line in points of a picture [w] wide and [h] high with this view box. None: something lies too far out.
    fn large(&self, w: f64, h: f64, view: (f64, f64)) -> Option<f64> {
        // (Where a part of the page is named, it is a part of the only one.)
        if self.percent && self.boxes > 0 || self.boxes > 1 || self.here.iter().chain(&self.used).any(|x| !x.is_finite()) {
            return None;
        }
        let point = (w / view.0).max(h / view.1);
        let place = At { scale: if self.boxes > 0 { self.side.max(view.0).max(view.1).max(1.0) } else { 1.0 }, away: 0.0 };
        let (r, a) = match self.uses {
            None => (self.here, place),
            Some(u) => (self.used.map(|x| x.max(0.0)), place.inside(u)),
        };
        // (Four of them: a shape's place and its size may all come from a sheet.)
        let more = (4.0 * self.sheet + self.line) * r[2].max(1.0);
        let all = view.0.max(view.1) * if self.percent { 2.0 } else { 1.0 };
        let far = ((r[0].max(all) + more) * a.scale + a.away) * point;
        let large = (r[1].max(all) + more) * a.scale * point;
        // (Not a number: too large to count with.)
        (far.max(large) * (SHOWN / w.max(h)).max(1.0) <= FAR).then_some(large)
    }
}

/// How much larger these transforms make something at most, and how far away they move it.
fn transform(v: &str) -> Option<At> {
    let mut all = At { scale: 1.0, away: 0.0 };
    let mut v = v.trim();
    while !v.is_empty() {
        let (name, rest) = v.split_once('(')?;
        let (inside, rest) = rest.split_once(')')?;
        v = rest.trim_start_matches([' ', ',', '\t', '\r', '\n']);
        let x = numbers(inside)?;
        let n = |i: usize| x.get(i).copied().unwrap_or(0.0);
        let at = match (name.trim(), x.len()) {
            ("translate", 1 | 2) => At { scale: 1.0, away: n(0) + n(1) },
            ("scale", 1 | 2) => At { scale: n(0).max(n(1)), away: 0.0 },
            ("rotate", 1) => At { scale: 1.0, away: 0.0 },
            // (There and back again around that place.)
            ("rotate", 3) => At { scale: 1.0, away: 3.0 * (n(1) + n(2)) },
            // (Its largest stretch, or a little more.)
            ("matrix", 6) => At { scale: (n(0) * n(0) + n(1) * n(1) + n(2) * n(2) + n(3) * n(3)).sqrt().min((n(0) + n(2)).max(n(1) + n(3))), away: n(4) + n(5) },
            ("skewX" | "skewY", 1) => At { scale: 1.0 + n(0).to_radians().tan().abs(), away: 0.0 },
            _ => return None,
        };
        all = at.inside(all).known()?;
    }
    Some(all)
}

/// The numbers in a list, without their signs.
fn numbers(s: &str) -> Option<Vec<f64>> {
    let b = s.as_bytes();
    let (mut all, mut i) = (vec![], 0);
    while i < b.len() {
        if b[i].is_ascii_whitespace() || b[i] == b',' {
            i += 1;
            continue;
        }
        let end = i + one(&b[i..]);
        all.push(number(s.get(i..end)?)?);
        i = end;
    }
    Some(all)
}

/// How many letters the number at the start of `b` has; they may follow each other without a gap ("1.5.5-3").
fn one(b: &[u8]) -> usize {
    let mut i = b.first().is_some_and(|c| matches!(c, b'+' | b'-')) as usize;
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    i = digits(i);
    if b.get(i) == Some(&b'.') {
        i = digits(i + 1);
    }
    if b.get(i).is_some_and(|c| matches!(c, b'e' | b'E')) {
        let e = i + 1 + b.get(i + 1).is_some_and(|c| matches!(c, b'+' | b'-')) as usize;
        if digits(e) > e {
            i = digits(e);
        }
    }
    i
}

/// A number without its sign. None for one so large that something is wrong with it.
fn number(s: &str) -> Option<f64> {
    s.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.')).then(|| s.parse::<f64>().ok())?.map(f64::abs).filter(|v| *v < 1e12)
}

/// The largest number in a path, and how far all steps lead that go on from where the one before ended.
fn path(d: &str) -> Option<(f64, f64)> {
    let b = d.as_bytes();
    let (mut max, mut sum, mut i, mut now, mut nth, mut turns) = (0f64, 0f64, 0, b' ', 0, 0f64);
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() || c == b',' {
            i += 1;
        } else if c.is_ascii_alphabetic() {
            (now, nth) = (c, 0);
            turns += c.eq_ignore_ascii_case(&b't') as u8 as f64;
            i += 1;
        } else {
            // (The two flags of an arc need no gap: "a1 1 0 0110 5".)
            let flag = now.eq_ignore_ascii_case(&b'a') && (nth % 7 == 3 || nth % 7 == 4);
            let n = if flag { 1 } else { one(&b[i..]) };
            let v = number(d.get(i..i + n)?)?;
            // (An arc whose end lies far away is as large as that.)
            max = max.max(v);
            if now.is_ascii_lowercase() {
                sum += v;
            }
            nth += 1;
            i += n;
        }
    }
    // ("T" turns the curve before around: it goes further each time.)
    // (An arc goes around: up to twice as far as its number, and larger ones than said where the end is farther away.)
    let max = if d.contains(['A', 'a']) { 2.0 * max } else { max };
    Some(if turns > 0.0 { (max * (2.0 + 2.0 * turns), sum * 3.0) } else { (max, sum) })
}

/// What points at what, for rings: drawing one ends some programs, and no icon has any.
#[derive(Default)]
struct Points<'a> {
    open: Vec<Vec<&'a str>>,
    to: std::collections::HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Points<'a> {
    fn element(&mut self, a: &[(&'a str, &'a str)], closed: bool) -> Option<()> {
        let own = |n: &str| n.rsplit(':').next().unwrap_or(n).to_ascii_lowercase();
        self.open.push(a.iter().filter(|(n, _)| own(n) == "id").map(|(_, v)| v.trim()).collect());
        for (n, v) in a {
            let n = own(n);
            if n != "href" && n != "clip-path" && !(n == "style" && v.to_ascii_lowercase().contains("clip-path")) || !v.contains('#') {
                continue;
            }
            if v.contains(['&', '\\']) {
                return None;
            }
            for t in v.split('#').skip(1) {
                let t = t.split([' ', '\t', '\r', '\n', ')', '"', '\'']).next().unwrap_or("");
                for name in self.open.iter().flatten() {
                    self.to.entry(name).or_default().push(t);
                }
            }
        }
        if closed {
            self.open.pop();
        }
        Some(())
    }

    /// None: something points at itself, also by way of others, or too many at each other in a row.
    fn straight(&self) -> Option<()> {
        let mut after = std::collections::HashMap::new();
        self.to.keys().try_for_each(|n| self.after(n, 0, &mut after).map(|_| ()))
    }

    /// How many come after a name; None in [after] while that is being counted.
    fn after(&self, name: &'a str, deep: usize, after: &mut std::collections::HashMap<&'a str, Option<usize>>) -> Option<usize> {
        if let Some(n) = after.get(name) {
            return *n;
        }
        if deep > CHAIN {
            return None;
        }
        after.insert(name, None);
        let mut most = 0;
        for t in self.to.get(name).into_iter().flatten() {
            most = most.max(self.after(t, deep + 1, after)? + 1);
        }
        after.insert(name, Some(most));
        (most <= CHAIN).then_some(most)
    }
}

/// Whether these bytes are such a drawing.
#[allow(dead_code)]
pub fn plain(b: &[u8]) -> bool {
    b.len() <= BYTES && std::str::from_utf8(b).is_ok_and(|s| walk(s).is_some())
}

/// None: no, or not sure.
fn walk(s: &str) -> Option<()> {
    let mut s = s.trim_start_matches('\u{FEFF}').trim_start();
    let mut open: Vec<&str> = vec![];
    let (mut elements, mut clips, mut uses, mut clipped, mut layers, mut gradients) = (0, 0, 0, 0, 0, 0);
    let (mut cost, mut wide, mut high) = (Cost::default(), 0.0, 0.0);
    let (mut reach, mut points, mut view) = (Reach::default(), Points::default(), (0.0, 0.0));
    loop {
        if clips > REPEATS || uses > REPEATS || clipped > REPEATS || layers > LAYERS || gradients > GRADIENTS {
            return None;
        }
        // Text between the tags: only blanks, or words inside a title, a description or notes.
        let i = match s.find('<') {
            Some(i) => i,
            None => {
                cost.shapes += layers as f64;
                if elements > 0 {
                    points.straight()?;
                    cost.large = reach.large(wide, high, view)?;
                }
                return (elements > 0 && open.is_empty() && s.trim().is_empty() && cost.seconds(wide, high) <= SECONDS).then_some(());
            }
        };
        let words = &s[..i];
        if open.last().is_some_and(|n| *n == "style") {
            style(words)?;
            reach.of_sheet(words)?;
            cost.sheet += words.len() as f64;
            layers += see_through(words);
        } else if open.is_empty() && !words.trim().is_empty() {
            return None;
        }
        s = &s[i..];
        if let Some(r) = s.strip_prefix("<!--") {
            s = &r[r.find("-->")? + 3..];
            continue;
        }
        if let Some(r) = s.strip_prefix("<![CDATA[") {
            // Only as many programs write it: around a style.
            let end = r.find("]]>")?;
            if open.last() != Some(&"style") {
                return None;
            }
            style(&r[..end])?;
            reach.of_sheet(&r[..end])?;
            cost.sheet += end as f64;
            layers += see_through(&r[..end]);
            s = &r[end + 3..];
            continue;
        }
        let end = tag_end(s)?;
        let tag = &s[1..end];
        s = &s[end + 1..];
        if let Some(d) = tag.strip_prefix('?') {
            // Only the line at the start, and only in the usual letters: in others the reader could read something else than this.
            let d = d.strip_prefix("xml")?.strip_suffix('?')?;
            let ours = |v: &str| ["utf-8", "utf8", "us-ascii", "ascii"].contains(&v.to_ascii_lowercase().as_str());
            if elements > 0 || !d.starts_with([' ', '\t', '\r', '\n']) || attributes(d)?.iter().any(|(n, v)| *n == "encoding" && !ours(v)) {
                return None;
            }
            continue;
        }
        if let Some(d) = tag.strip_prefix('!') {
            // A document type that adds nothing of its own.
            if elements > 0 || !d.starts_with("DOCTYPE") || d.contains('[') {
                return None;
            }
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            if open.pop()? != name.trim_end() {
                return None;
            }
            reach.open.pop();
            points.open.pop();
            continue;
        }
        let (tag, closed) = tag.strip_suffix('/').map_or((tag, false), |t| (t, true));
        let n = tag.find([' ', '\t', '\r', '\n']).unwrap_or(tag.len());
        let name = &tag[..n];
        let attributes = attributes(&tag[n..])?;
        elements += 1;
        if elements > ELEMENTS || open.len() >= DEEP || (elements > 1 && open.is_empty()) {
            return None;
        }
        // "svg:path" is a path. Notes of drawing programs have a prefix of their own, and the reader leaves them out.
        let (prefix, local) = name.split_once(':').unwrap_or(("", name));
        let ours = prefix.is_empty() || prefix == "svg";
        let local = local.to_ascii_lowercase();
        if elements == 1 && !(ours && local == "svg") || ours && !KNOWN.contains(&local.as_str()) || !ours && open.last() == Some(&"style") {
            return None;
        }
        if elements == 1 {
            (wide, high) = size(&attributes)?;
            view = view_box(&attributes).unwrap_or((wide, high));
        }
        // (Notes of drawing programs aren't drawn.)
        reach.element(if ours { &local } else { "title" }, if ours { &attributes } else { &[] }, closed)?;
        points.element(if ours { &attributes } else { &[] }, closed)?;
        if ours {
            clips += (local == "clippath") as usize;
            uses += (local == "use") as usize;
            gradients += local.ends_with("gradient") as usize;
            let long: f64 = attributes.iter().filter(|(n, _)| *n == "d" || *n == "points").map(|(_, v)| length(v)).sum();
            let long = long.powf(1.5);
            cost.elements += 1.0;
            cost.stops += (local == "stop") as u8 as f64;
            cost.uses += (local == "use") as i32;
            if open.iter().any(|n| n.to_ascii_lowercase().ends_with("clippath")) {
                cost.cuts += long + 1000.0;
            } else if ["path", "rect", "circle", "ellipse", "line", "polyline", "polygon"].contains(&local.as_str()) {
                cost.shapes += 1.0;
                cost.paths += long;
            }
        }
        for (n, v) in attributes {
            // No other name for the drawing's own elements, or it could be anything.
            if n.starts_with("xmlns:") && n != "xmlns:svg" && v.trim() == "http://www.w3.org/2000/svg" || n == "xmlns:svg" && v != "http://www.w3.org/2000/svg" {
                return None;
            }
            let n = n.to_ascii_lowercase();
            clipped += (n == "clip-path" || n == "style" && v.contains("clip-path")) as usize;
            match n.as_str() {
                "style" => {
                    style(v)?;
                    layers += see_through(v);
                }
                // (Written out here it is harmless when it says nothing.)
                "filter" | "mask" | "marker" | "marker-start" | "marker-mid" | "marker-end" | "stroke-dasharray" if v.trim() != "none" => return None,
                "opacity" | "mix-blend-mode" | "isolation" => layers += 1,
                _ => (),
            }
        }
        if !closed {
            open.push(if ours && local == "style" { "style" } else { name });
        }
    }
}

/// How long the lines are, in letters. Few letters can make a very large curve: arcs, and "T", which goes further each time.
fn length(d: &str) -> f64 {
    d.len() as f64 * if d.contains(['T', 't']) { 3.0 } else if d.contains(['A', 'a']) { 1.6 } else { 1.0 }
}

/// Where the tag at the start of `s` ends: ">" may also stand in a value.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.bytes().enumerate().skip(1) {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), b'<') | (None, b'<') => return None,
            (Some(_), _) => (),
            (None, b'"' | b'\'') => quote = Some(c),
            (None, b'>') => return Some(i),
            _ => (),
        }
    }
    None
}

/// The names and values in a tag. None when one isn't written as usual, or holds a letter written as a number: that could be
/// a word this looks for.
fn attributes(mut s: &str) -> Option<Vec<(&str, &str)>> {
    let mut all = vec![];
    loop {
        s = s.trim_start();
        if s.is_empty() {
            return Some(all);
        }
        let i = s.find('=')?;
        let name = s[..i].trim_end();
        let v = s[i + 1..].trim_start();
        let q = v.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let end = v[1..].find(q)? + 1;
        let value = &v[1..end];
        if name.is_empty() || name.contains(|c: char| c.is_whitespace() || c == '&') || value.contains("&#") {
            return None;
        }
        all.push((name, value));
        s = &v[end + 1..];
    }
}

/// What may stand in a style: no letters written as numbers, nothing from elsewhere, none of the costly things.
fn style(s: &str) -> Option<()> {
    let s = s.to_ascii_lowercase();
    let bare: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let costly = ["filter:", "mask:", "mask-image:", "marker:", "marker-start:", "marker-mid:", "marker-end:", "stroke-dasharray:"];
    // (A clip-path in a sheet could stand for thousands of elements; in an element's own style it is counted.)
    let bad = s.contains(['\\', '@', '&'])
        || s.contains("/*")
        || s.contains('{') && (bare.contains("clip-path") || s.len() > 20_000)
        || costly.iter().any(|w| bare.match_indices(w).any(|(i, _)| !bare[i + w.len()..].starts_with("none")));
    (!bad).then_some(())
}

/// How many see-through groups a style can make. One in a sheet counts for all there may be.
fn see_through(s: &str) -> usize {
    let bare: String = s.to_ascii_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    let n = bare.match_indices("opacity:").filter(|(i, _)| !bare[..*i].ends_with('-')).count() + bare.matches("mix-blend-mode:").count() + bare.matches("isolation:").count();
    if bare.contains('{') { n * (LAYERS + 1) } else { n }
}

/// The drawing says how large it is, and that isn't much.
fn size(a: &[(&str, &str)]) -> Option<(f64, f64)> {
    let of = |name: &str| a.iter().find(|(n, _)| *n == name).map(|(_, v)| v.trim());
    let fits = |v: f64| (v > 0.0 && v <= SIDE).then_some(v);
    // (None: not said, or in parts of the page.)
    let side = |name: &str| -> Option<Option<f64>> {
        match of(name) {
            None => Some(None),
            Some(v) if v.ends_with('%') => Some(None),
            Some(v) => {
                let (v, by) = v.strip_suffix("pt").map_or((v.strip_suffix("px").unwrap_or(v), 1.0), |v| (v, 4.0 / 3.0));
                Some(Some(fits(v.trim().parse::<f64>().ok()? * by)?))
            }
        }
    };
    let (w, h) = (side("width")?, side("height")?);
    if let (Some(w), Some(h)) = (w, h) {
        return Some((w, h));
    }
    // Without its own: that of its view box, or as much as goes with the other side.
    let (bw, bh) = view_box(a)?;
    let (bw, bh) = (fits(bw)?, fits(bh)?);
    Some((w.unwrap_or(bw.max(h.map_or(0.0, |h| h * bw / bh))), h.unwrap_or(bh.max(w.map_or(0.0, |w| w * bh / bw))))).filter(|(w, h)| *w <= SIDE && *h <= SIDE)
}

fn view_box(a: &[(&str, &str)]) -> Option<(f64, f64)> {
    let v = a.iter().find(|(n, _)| *n == "viewBox")?.1;
    let b: Vec<f64> = v.split([' ', ',', '\t', '\r', '\n']).filter(|x| !x.is_empty()).map_while(|x| x.parse().ok()).collect();
    Some((*b.get(2)?, *b.get(3)?)).filter(|(w, h)| *w > 0.0 && *h > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(inside: &str) -> bool {
        plain(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\">{inside}</svg>").as_bytes())
    }

    #[test]
    fn icons_are_plain() {
        for s in [
            // As icon packs have them.
            "<svg role=\"img\" viewBox=\"0 0 24 24\" xmlns=\"http://www.w3.org/2000/svg\"><title>GitHub</title><path d=\"M12 .297c-6.63 0-12 5.373-12 12z\"/></svg>",
            // As a drawing program writes them.
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"no\"?>\n<!-- Created with Inkscape (http://www.inkscape.org/) -->\n<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\">\n<svg xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:svg=\"http://www.w3.org/2000/svg\" xmlns=\"http://www.w3.org/2000/svg\" xmlns:inkscape=\"x\" width=\"512px\" height=\"512\" viewBox=\"0 0 512 512\"><metadata><rdf:RDF><dc:title>A &amp; B</dc:title></rdf:RDF></metadata><inkscape:view a='1 > 0'/><svg:g style=\"fill:#ff0000;fill-opacity:1;stroke:none;filter:none\"><path d=\"M0 0h9\"/></svg:g></svg>\n",
            // As app catalogues have them: sheet of colours, gradients, a cut-out.
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100%\" height=\"100%\" viewBox=\"0,0,1024,1024\"><style type=\"text/css\"><![CDATA[ .st0{fill:#0095D5;} .st1{fill-opacity:.5;} ]]></style><defs><linearGradient id=\"a\"><stop offset=\"0\" style=\"stop-color:#fff;stop-opacity:0\"/></linearGradient><clipPath id=\"b\"><rect width=\"9\" height=\"9\"/></clipPath></defs><g clip-path=\"url(#b)\" opacity=\".5\"><circle class=\"st0\" r=\"9\" fill=\"url(#a)\"/></g><use href=\"#a\"/></svg>",
        ] {
            assert!(plain(s.as_bytes()), "{s}");
        }
        assert!(of("<g/>"));
    }

    #[test]
    fn what_could_cost_much_is_not() {
        for s in ["<mask id=\"a\"/>", "<filter/>", "<svg:filter/>", "<pattern/>", "<marker/>", "<image/>", "<foreignObject/>", "<text/>", "<animate/>", "<a/>", "<script/>", "<switch/>",
            "<g filter=\"blur(9px)\"/>", "<g style=\"filter : blur(9px)\"/>", "<g style=\"f\\69lter:blur(9px)\"/>", "<g style=\"&#102;ilter:blur(9px)\"/>", "<g style=\"fil/**/ter:blur(9px)\"/>", "<path stroke-dasharray=\"0.001\"/>",
            "<style>@import url(a.css);</style>", "<style><![CDATA[g{filter:blur(9px)}]]></style>", "<style>g{opacity:.5}</style>", "<style>path{clip-path:url(#a)}</style>", "<style>path{mask:url(#a)}</style>", "<style>path{mix-blend-mode:screen}</style>",
            "<g><![CDATA[ ]]></g>", "<g xmlns:x=\"http://www.w3.org/2000/svg\"><x:mask/></g>", "<g xmlns:x=\"http://www.w3.org&#47;2000/svg\"><x:mask/></g>", "<g a=\"<\"/>", "<g a=b/>", "<g", "<g>", "</g>", "<?xml-stylesheet href=\"a.css\"?>", "<!ENTITY a \"b\">"] {
            assert!(!of(s), "{s}");
        }
        let head = "<svg xmlns=\"http://www.w3.org/2000/svg\"";
        for s in ["<!DOCTYPE svg [<!ENTITY a \"b\">]><svg viewBox=\"0 0 9 9\"/>", "<?xml version=\"1.0\" encoding=\"UTF-7\"?><svg viewBox=\"0 0 9 9\"/>", "<?xml-stylesheet href=\"a\"?><svg viewBox=\"0 0 9 9\"/>", "hello", "", "<g/>",
            "<svg viewBox=\"0 0 9 9\"/><svg viewBox=\"0 0 9 9\"/>", "<svg viewBox=\"0 0 9 9\"/>x", "x<svg viewBox=\"0 0 9 9\"/>", "\u{1f}\u{8b}"] {
            assert!(!plain(s.as_bytes()), "{s}");
        }
        for s in ["", " width=\"9\"", " width=\"9999\" height=\"9\"", " width=\"1e9\" height=\"9\"", " width=\"nan\" height=\"9\"", " width=\"-9\" height=\"9\"", " width=\"30cm\" height=\"9\"", " viewBox=\"0 0 9999 9\"", " viewBox=\"0 0 9\"", " width=\"2000\" viewBox=\"0 0 1 9\""] {
            assert!(!plain(format!("{head}{s}/>").as_bytes()), "{s}");
        }
        assert!(plain(format!("{head} width=\"9\" height=\"9pt\"/>").as_bytes()));
        assert!(!plain(b"<svg viewBox=\"0 0 9 9\">\xFF</svg>"));
    }

    #[test]
    fn small_words_for_something_huge_are_not() {
        let arcs: String = (0..300).map(|i| format!("A{} {} 0 1 1 {} {}", 9 + i * 37 % 91, 9 + i * 53 % 91, i * 71 % 97, i * 29 % 89)).collect();
        let arcs = arcs.as_str();
        let with = |head: &str, inside: &str| plain(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" {head}>{inside}</svg>").as_bytes());
        let on = |inside: &str| with("width=\"100\" height=\"100\" viewBox=\"0 0 100 100\"", inside);
        let by = |t: &str| on(&format!("<path transform=\"{t}\" d=\"M0 0{arcs}\"/>"));
        // As icons have it: larger, smaller, turned, there and back.
        for t in ["", "scale(3)", "scale(0.01)", "translate(0,512) scale(0.1,-0.1)", "matrix(.98 0 0 -.98 -7e2 5E+2)", "rotate(45 50 50)", "rotate(-90),skewX(-12)", "scale(1000) scale(.001)"] {
            assert!(by(t), "{t}");
        }
        // Too large, in every way to write it; and what isn't one of them.
        for t in ["scale(30000)", "scale(1 30000)", "scale(200)scale(200)", "matrix(30000 0 0 30000 0 0)", "matrix(1 0 30000 1 0 0)", "translate(3000000)", "rotate(9 3e6 0)", "skewY(89.999)", "scale(1e999)", "scale(nan)", "scale(2", "grow(2)", "scale(1 2 3)"] {
            assert!(!by(t), "{t}");
        }
        let far = |s: &str| assert!(!on(s), "{s}");
        for inside in [
            format!("<g transform=\"scale(200)\"><g transform=\"scale(200)\"><path d=\"M0 0{arcs}\"/></g></g>"),
            format!("<path style=\"transform:scale(30000)\" d=\"M0 0{arcs}\"/>"),
            format!("<style>path{{transform: scale(30000)}}</style><path d=\"M0 0{arcs}\"/>"),
            format!("<svg width=\"100\" height=\"100\" viewBox=\"0 0 .003 .003\"><path d=\"M0 0{arcs}\"/></svg>"),
            format!("<symbol id=\"a\" viewBox=\"0 0 .003 .003\"><path d=\"M0 0{arcs}\"/></symbol><use href=\"#a\"/>"),
            format!("<symbol id=\"a\" viewBox=\"0 0 9 9\"><path d=\"M0 0{arcs}\"/></symbol><use href=\"#a\" width=\"300000\" height=\"300000\"/>"),
            // (Used from outside, the small scale around it doesn't count.)
            format!("<g transform=\"scale(.0001)\"><path id=\"a\" transform=\"scale(9000)\" d=\"M0 0{arcs}\"/></g><use href=\"#a\" transform=\"scale(9)\"/>"),
            format!("<path d=\"M0 0{}\"/>", arcs.replace("A9 ", "A9000000 ")),
            format!("<path d=\"M0 0{}\"/>", "h900000".repeat(9)),
            format!("<path d=\"M0 0{}\"/>", "t99 9".repeat(2000)),
        ] {
            far(&inside);
        }
        for s in ["<circle r=\"3e6\"/>", "<circle r=\"30000in\"/>", "<circle r=\"9em\"/>", "<circle style=\"r:3000000px\"/>", "<style>circle{r:3000000px}</style><circle/>", "<path stroke-width=\"3e6\" d=\"M0 0h9\"/>", "<path style=\"stroke-width:3e6\" d=\"M0 0h9\"/>",
            "<g stroke-width=\"900\"><path transform=\"scale(9000)\" d=\"M0 0h9\"/></g>", "<rect x=\"900%\"/>", "<polygon points=\"0,0 3e6,1 2 2\"/>", "<clipPath clipPathUnits=\"objectBoundingBox\"/>", "<path d=\"M0 0 1..x\"/>"] {
            far(s);
        }
        assert!(!with("width=\"100\" height=\"100\" viewBox=\"0 0 .003 .003\"", &format!("<path d=\"M0 0{arcs}\"/>")));
        // So large that it can't be counted, and then nothing: that hides neither.
        let huge = "scale(1e11)".repeat(30);
        far(&format!("<path transform=\"{huge}scale(0)\" d=\"M0 0{arcs}\"/>"));
        far(&format!("<g transform=\"{huge}\"><g transform=\"scale(0)\"><path d=\"M0 0{arcs}\"/></g></g>"));
        far(&format!("<g transform=\"{}\"><g transform=\"{}\"><path transform=\"scale(0)\" d=\"M0 0{arcs}\"/></g></g>", "scale(1e11)".repeat(20), "scale(1e11)".repeat(20)));
        far(&format!("<g id=\"a\"><path d=\"M0 0{arcs}\"/></g><use href=\"#a\" transform=\"{huge}scale(0)\"/>"));
        far(&format!("<g id=\"a\"><path d=\"M0 0h9\"/></g>{}", format!("<use href=\"#a\" transform=\"{}\"/>", "scale(1e11)".repeat(9)).repeat(8)));
        assert!(by("scale(0)") && on("<use href=\"#a\" transform=\"scale(0)\"/>") && on("<g transform=\"scale(0)\"><g transform=\"scale(0)\"/></g>"));
        // Many round ones far outside.
        let round = |n: usize| on(&"<circle transform=\"scale(3000)\" r=\"100\"/>".repeat(n));
        assert!(round(9) && !round(1400));
        // As icons have them too.
        for s in ["<rect width=\"100%\" height=\"100%\"/>", "<path style=\"stroke-width:.2646px;text-transform:none\" d=\"m1.5.5-3e-1zM0,0a1 1 0 0110 5\"/>", "<symbol id=\"a\" viewBox=\"0 0 24 24\"><path d=\"M0 0h9\"/></symbol><use href=\"#a\"/>", "<rect width=\"auto\" height=\"2.5mm\"/>"] {
            assert!(on(s), "{s}");
        }
        assert_eq!(path("a1 1 0 0110 5"), Some((20.0, 18.0)));
        assert_eq!(numbers("1.5.5-3e-1,+2"), Some(vec![1.5, 0.5, 0.3, 2.0]));
    }

    #[test]
    fn rings_are_not() {
        for s in ["<g id=\"a\"><use href=\"#a\"/></g>", "<use id=\"a\" xlink:href=\"#a\"/>", "<g id=\"a\"><use href=\"#b\"/></g><g id=\"b\"><use href=\"#a\"/></g>", "<clipPath id=\"a\" clip-path=\"url(#a)\"/>",
            "<clipPath id=\"a\"><rect style=\"clip-path:url('#a')\"/></clipPath>", "<linearGradient id=\"a\" xlink:href=\"#b\"/><linearGradient id=\"b\" xlink:href=\"#a\"/>"] {
            assert!(!of(s), "{s}");
        }
        let row = |n: usize| of(&(0..n).map(|i| format!("<linearGradient id=\"a{i}\" href=\"#a{}\"/>", i + 1)).collect::<String>());
        assert!(row(CHAIN) && !row(CHAIN + 1));
        assert!(of("<g id=\"a\"/><use href=\"#a\"/><use href=\"#a\"/><use href=\"#gone\"/>"));
    }

    #[test]
    fn not_too_many() {
        let nest = |n: usize| of(&format!("{}{}", "<g>".repeat(n), "</g>".repeat(n)));
        assert!(nest(DEEP - 1) && !nest(DEEP));
        for (s, most) in [
            ("<g/>", ELEMENTS - 1),
            ("<use/>", REPEATS),
            ("<clipPath/>", REPEATS),
            ("<g clip-path=\"url(#a)\"/>", REPEATS),
            ("<g style=\"clip-path: url(#a)\"/>", REPEATS),
            ("<g opacity=\".5\"/>", LAYERS),
            ("<g style=\"fill:red; opacity : .5\"/>", LAYERS),
            ("<linearGradient/>", GRADIENTS),
        ] {
            assert!(of(&s.repeat(most)) && !of(&s.repeat(most + 1)), "{s}");
        }
        assert!(!of(&" ".repeat(BYTES)));
        // Together too: shapes on a large picture, long paths, repeated ones, cut ones.
        let on = |side: u32, inside: String| plain(format!("<svg width=\"{side}\" height=\"{side}\">{inside}</svg>").as_bytes());
        let path = |n: usize| format!("<path d=\"M0 0{}\"/>", "h1".repeat(n / 2));
        assert!(on(24, "<rect/>".repeat(2900)) && on(512, "<rect/>".repeat(200)) && !on(1024, "<rect/>".repeat(200)));
        assert!(on(24, path(20_000)) && on(512, path(8_000)) && !on(1024, path(20_000)));
        assert!(on(24, "<use/>".repeat(8)) && on(512, path(1_000) + "<use/>") && !on(512, path(4_000) + &"<use/>".repeat(4)));
        assert!(on(512, format!("<clipPath>{}</clipPath>{}", "<rect/>", "<rect/>".repeat(100))) && !on(512, format!("<clipPath>{}</clipPath>{}", path(8_000), "<rect/>".repeat(100))));
    }
}
