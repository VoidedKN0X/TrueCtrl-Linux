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
}

impl Cost {
    fn seconds(&self, w: f64, h: f64) -> f64 {
        // (Something cut costs as much on a small picture.)
        let path = 1.2e-6 * if self.cuts > 0.0 { 1.3 * (w.max(h) / 1024.0).sqrt().max(1.0) } else { (w.max(h) / 1024.0).sqrt() };
        let shape = 4e-5 + w * h * 1.1e-8 * (1.0 + self.stops / 100.0) + self.cuts * path;
        2f64.powi(self.uses) * (self.shapes * shape + self.paths * path) + self.elements * 1e-4 * (1.0 + self.sheet / 5000.0)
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
    loop {
        if clips > REPEATS || uses > REPEATS || clipped > REPEATS || layers > LAYERS || gradients > GRADIENTS {
            return None;
        }
        // Text between the tags: only blanks, or words inside a title, a description or notes.
        let i = match s.find('<') {
            Some(i) => i,
            None => {
                cost.shapes += layers as f64;
                return (elements > 0 && open.is_empty() && s.trim().is_empty() && cost.seconds(wide, high) <= SECONDS).then_some(());
            }
        };
        let words = &s[..i];
        if open.last().is_some_and(|n| *n == "style") {
            style(words)?;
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
        }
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
    let b: Vec<f64> = of("viewBox")?.split([' ', ',', '\t', '\n']).filter(|x| !x.is_empty()).map_while(|x| x.parse().ok()).collect();
    let (bw, bh) = (fits(*b.get(2)?)?, fits(*b.get(3)?)?);
    Some((w.unwrap_or(bw.max(h.map_or(0.0, |h| h * bw / bh))), h.unwrap_or(bh.max(w.map_or(0.0, |w| w * bh / bw))))).filter(|(w, h)| *w <= SIDE && *h <= SIDE)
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
