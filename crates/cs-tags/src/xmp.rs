//! XMP: an XML text with information. It is read into a small tree; what is not changed is written back letter for
//! letter. Properties are found by their namespace address, not by the usual short name in front of them.

use crate::Error;

pub const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XMLNS: &str = "http://www.w3.org/2000/xmlns/";
/// Deeper than any real XMP.
const MAX_DEPTH: usize = 64;

/// The usual short names, and the address of each.
pub const SPACES: &[(&str, &str)] = &[
    ("dc", "http://purl.org/dc/elements/1.1/"),
    ("xmp", "http://ns.adobe.com/xap/1.0/"),
    ("exif", "http://ns.adobe.com/exif/1.0/"),
    ("photoshop", "http://ns.adobe.com/photoshop/1.0/"),
    ("Iptc4xmpCore", "http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/"),
    ("Iptc4xmpExt", "http://iptc.org/std/Iptc4xmpExt/2008-02-29/"),
    ("MicrosoftPhoto", "http://ns.microsoft.com/photo/1.0/"),
    ("MP", "http://ns.microsoft.com/photo/1.2/"),
    ("mwg-rs", "http://www.metadataworkinggroup.com/schemas/regions/"),
    ("stArea", "http://ns.adobe.com/xmp/sType/Area#"),
    ("stDim", "http://ns.adobe.com/xap/1.0/sType/Dimensions#"),
];

pub fn space(prefix: &str) -> &'static str {
    SPACES.iter().find(|s| s.0 == prefix).map_or("", |s| s.1)
}

#[derive(Clone, Debug, PartialEq)]
enum Node {
    El(El),
    /// Text, comments and so on, exactly as they were.
    Raw(String),
}

#[derive(Clone, Debug, PartialEq, Default)]
struct El {
    name: String,
    /// Names and values as they are in the file (`&amp;` stays `&amp;`), and the space before each.
    attrs: Vec<(String, String)>,
    kids: Vec<Node>,
}

pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            // Not allowed in XML at all.
            c if (c as u32) < 32 && !matches!(c, '\t' | '\n' | '\r') => {}
            '\u{fffe}' | '\u{ffff}' => {}
            c => o.push(c),
        }
    }
    o
}

fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut o = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        o.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|&e| e < 12) else {
            o.push('&');
            rest = &rest[1..];
            continue;
        };
        let c = match &rest[1..end] {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            n => n
                .strip_prefix("#x")
                .map(|h| u32::from_str_radix(h, 16))
                .or_else(|| n.strip_prefix('#').map(str::parse))
                .and_then(Result::ok)
                .and_then(char::from_u32),
        };
        match c {
            Some(c) => o.push(c),
            None => o.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    o + rest
}

struct Parser<'a> {
    s: &'a str,
}

impl<'a> Parser<'a> {
    const BAD: Error = Error::Damaged("the XMP text is not valid XML");

    fn until(&mut self, end: &str) -> Result<&'a str, Error> {
        let i = self.s.find(end).ok_or(Self::BAD)? + end.len();
        let (a, b) = self.s.split_at(i);
        self.s = b;
        Ok(a)
    }

    /// Everything up to the end tag of the element we are in (or the end of the text at the top).
    fn nodes(&mut self, inside: Option<&str>, depth: usize) -> Result<Vec<Node>, Error> {
        if depth > MAX_DEPTH {
            return Err(Self::BAD);
        }
        let mut v = Vec::new();
        loop {
            if self.s.is_empty() {
                return if inside.is_none() { Ok(v) } else { Err(Self::BAD) };
            }
            if !self.s.starts_with('<') {
                let i = self.s.find('<').unwrap_or(self.s.len());
                let (a, b) = self.s.split_at(i);
                self.s = b;
                v.push(Node::Raw(a.into()));
            } else if self.s.starts_with("<!--") {
                v.push(Node::Raw(self.until("-->")?.into()));
            } else if self.s.starts_with("<?") {
                v.push(Node::Raw(self.until("?>")?.into()));
            } else if self.s.starts_with("<![CDATA[") {
                let t = self.until("]]>")?;
                v.push(Node::Raw(escape(&t[9..t.len() - 3])));
            } else if self.s.starts_with("<!") {
                return Err(Error::Unsupported("the XMP text has a document type"));
            } else if let Some(r) = self.s.strip_prefix("</") {
                let end = r.find('>').ok_or(Self::BAD)?;
                if inside != Some(r[..end].trim_end()) {
                    return Err(Self::BAD);
                }
                self.s = &r[end + 1..];
                return Ok(v);
            } else {
                v.push(Node::El(self.element(depth)?));
            }
        }
    }

    fn name(&mut self) -> Result<String, Error> {
        let i = self
            .s
            .find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/' | '<' | '"' | '\''))
            .ok_or(Self::BAD)?;
        if i == 0 {
            return Err(Self::BAD);
        }
        let (a, b) = self.s.split_at(i);
        self.s = b;
        Ok(a.into())
    }

    fn element(&mut self, depth: usize) -> Result<El, Error> {
        self.s = &self.s[1..];
        let mut e = El { name: self.name()?, ..Default::default() };
        loop {
            self.s = self.s.trim_start();
            if let Some(r) = self.s.strip_prefix("/>") {
                self.s = r;
                return Ok(e);
            }
            if let Some(r) = self.s.strip_prefix('>') {
                self.s = r;
                e.kids = self.nodes(Some(&e.name.clone()), depth + 1)?;
                return Ok(e);
            }
            let n = self.name()?;
            self.s = self.s.trim_start().strip_prefix('=').ok_or(Self::BAD)?.trim_start();
            let q = self.s.chars().next().filter(|c| matches!(c, '"' | '\'')).ok_or(Self::BAD)?;
            self.s = &self.s[1..];
            let i = self.s.find(q).ok_or(Self::BAD)?;
            let v = self.s[..i].replace('"', "&quot;");
            self.s = &self.s[i + 1..];
            if e.attrs.iter().any(|a| a.0 == n) {
                return Err(Self::BAD);
            }
            e.attrs.push((n, v));
        }
    }
}

fn write(n: &Node, o: &mut String) {
    let e = match n {
        Node::Raw(r) => return o.push_str(r),
        Node::El(e) => e,
    };
    o.push('<');
    o.push_str(&e.name);
    let many = e.attrs.len() > 2;
    for (k, v) in &e.attrs {
        o.push_str(if many { "\n  " } else { " " });
        o.push_str(k);
        o.push_str("=\"");
        o.push_str(v);
        o.push('"');
    }
    if e.kids.is_empty() {
        return o.push_str("/>");
    }
    o.push('>');
    e.kids.iter().for_each(|k| write(k, o));
    o.push_str("</");
    o.push_str(&e.name);
    o.push('>');
}

/// Which address each short name stands for, from the outside in.
type Scope = Vec<(String, String)>;

fn enter(scope: &Scope, e: &El) -> Scope {
    let mut s = scope.clone();
    for (k, v) in &e.attrs {
        if k == "xmlns" {
            s.push((String::new(), unescape(v)));
        } else if let Some(p) = k.strip_prefix("xmlns:") {
            s.push((p.into(), unescape(v)));
        }
    }
    s
}

/// (address, name) of a name such as `dc:title`.
fn resolve<'a>(scope: &'a Scope, name: &'a str, attr: bool) -> (&'a str, &'a str) {
    let (p, n) = name.split_once(':').unwrap_or(("", name));
    if p == "xmlns" || name == "xmlns" {
        return (XMLNS, n);
    }
    if attr && p.is_empty() {
        return ("", n);
    }
    (scope.iter().rev().find(|s| s.0 == p).map_or("", |s| s.1.as_str()), n)
}

/// Does every short name in here stand for an address? (If not, declaring it for a new value would wake up old ones.)
fn known(scope: &Scope, e: &El) -> bool {
    let s = enter(scope, e);
    let ok = |n: &str, attr| n.starts_with("xml:") || !n.contains(':') || !resolve(&s, n, attr).0.is_empty();
    ok(&e.name, false) && e.attrs.iter().all(|a| ok(&a.0, true)) && e.els().all(|k| known(&s, k))
}

impl El {
    fn is(&self, scope: &Scope, space: &str, name: &str) -> bool {
        resolve(&enter(scope, self), &self.name, false) == (space, name)
    }
    fn els(&self) -> impl Iterator<Item = &El> {
        self.kids.iter().filter_map(|k| if let Node::El(e) = k { Some(e) } else { None })
    }
    fn text(&self) -> String {
        unescape(&self.kids.iter().map(|k| if let Node::Raw(r) = k { r.as_str() } else { "" }).collect::<String>())
    }
}

/// A value to write.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Text(String),
    /// One text in several languages; this is the main one.
    Lang(String),
    Bag(Vec<String>),
    Seq(Vec<String>),
}

/// A frame around a face: middle and size in parts of the picture, and the name.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Region {
    pub name: String,
    pub area: Option<[f64; 4]>,
}

pub struct Xmp {
    nodes: Vec<Node>,
}

const HEAD: &str = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n";

impl Xmp {
    pub fn new() -> Self {
        let t = format!(
            "{HEAD}<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n<rdf:RDF xmlns:rdf=\"{RDF}\">\n<rdf:Description \
             rdf:about=\"\"></rdf:Description>\n</rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>"
        );
        Self { nodes: Parser { s: &t }.nodes(None, 0).unwrap_or_default() }
    }

    pub fn parse(b: &[u8]) -> Result<Self, Error> {
        let s = std::str::from_utf8(b).map_err(|_| Error::Unsupported("the XMP text is not UTF-8"))?;
        // Room that was left for later changes, and zeros some programs put at the end.
        let s = s.trim_end_matches('\0').trim_start_matches('\u{feff}');
        let x = Self { nodes: Parser { s }.nodes(None, 0)? };
        let (scope, rdf) = x.rdf().ok_or(Error::Damaged("the XMP text has no RDF part"))?;
        // Information about the photo is in rdf:Description; anything else there is too unusual to change safely.
        if rdf.els().any(|e| !e.is(&scope, RDF, "Description") || !known(&scope, e)) {
            return Err(Error::Unsupported("the XMP text is written in an unusual way"));
        }
        Ok(x)
    }

    fn rdf(&self) -> Option<(Scope, &El)> {
        fn find<'a>(v: &'a [Node], scope: &Scope, depth: usize) -> Option<(Scope, &'a El)> {
            for n in v {
                let Node::El(e) = n else { continue };
                let s = enter(scope, e);
                if e.is(scope, RDF, "RDF") {
                    return Some((s, e));
                }
                if depth < 3
                    && let Some(x) = find(&e.kids, &s, depth + 1)
                {
                    return Some(x);
                }
            }
            None
        }
        find(&self.nodes, &vec![], 0)
    }

    fn rdf_mut(&mut self) -> Option<(Scope, &mut El)> {
        fn find<'a>(v: &'a mut [Node], scope: &Scope, depth: usize) -> Option<(Scope, &'a mut El)> {
            for n in v {
                let Node::El(e) = n else { continue };
                let s = enter(scope, e);
                if e.is(scope, RDF, "RDF") {
                    return Some((s, e));
                }
                if depth < 3
                    && let Some(x) = find(&mut e.kids, &s, depth + 1)
                {
                    return Some(x);
                }
            }
            None
        }
        find(&mut self.nodes, &vec![], 0)
    }

    /// Every description: the names known inside it, and the element.
    fn each(&self) -> Vec<(Scope, &El)> {
        let Some((s, r)) = self.rdf() else { return vec![] };
        r.els().map(|e| (enter(&s, e), e)).collect()
    }

    /// The texts of a property, whatever way it is written (attribute, element, list, languages: main one first).
    pub fn texts(&self, space: &str, name: &str) -> Vec<String> {
        for (s, d) in self.each() {
            if let Some(a) = d.attrs.iter().find(|a| resolve(&s, &a.0, true) == (space, name)) {
                return vec![unescape(&a.1)];
            }
            let Some(p) = d.els().find(|e| e.is(&s, space, name)) else { continue };
            let sp = enter(&s, p);
            let Some(list) = p.els().next() else { return vec![p.text().trim().to_string()] };
            let mut v: Vec<(bool, String)> = list
                .els()
                .filter(|e| e.is(&enter(&sp, list), RDF, "li"))
                .map(|e| (e.attrs.iter().any(|a| a.0 == "xml:lang" && a.1 != "x-default"), e.text()))
                .collect();
            v.sort_by_key(|x| x.0);
            return v.into_iter().map(|x| x.1).collect();
        }
        vec![]
    }

    pub fn text(&self, space: &str, name: &str) -> Option<String> {
        self.texts(space, name).into_iter().next().filter(|t| !t.is_empty())
    }

    pub fn has(&self, space: &str, name: &str) -> bool {
        self.each().iter().any(|(s, d)| {
            d.attrs.iter().any(|a| resolve(s, &a.0, true) == (space, name)) || d.els().any(|e| e.is(s, space, name))
        })
    }

    /// Remove every property for which `gone(address, name)` holds.
    pub fn remove(&mut self, gone: impl Fn(&str, &str) -> bool) -> bool {
        let Some((scope, rdf)) = self.rdf_mut() else { return false };
        let mut any = false;
        for n in &mut rdf.kids {
            let Node::El(d) = n else { continue };
            let s = enter(&scope, d);
            let before = (d.attrs.len(), d.kids.len());
            d.attrs.retain(|a| {
                let (sp, n) = resolve(&s, &a.0, true);
                sp == XMLNS || sp == RDF || sp.is_empty() || !gone(sp, n)
            });
            let mut kids: Vec<Node> = Vec::with_capacity(d.kids.len());
            for k in std::mem::take(&mut d.kids) {
                if let Node::El(e) = &k {
                    let inner = enter(&s, e);
                    let (sp, n) = resolve(&inner, &e.name, false);
                    if gone(sp, n) {
                        // The line break in front of it goes too.
                        if matches!(kids.last(), Some(Node::Raw(r)) if r.trim().is_empty()) {
                            kids.pop();
                        }
                        continue;
                    }
                }
                kids.push(k);
            }
            d.kids = kids;
            any |= before != (d.attrs.len(), d.kids.len());
        }
        any
    }

    /// Set a property (a former value goes). Nothing happens when it is there like this already.
    pub fn set(&mut self, prefix: &str, name: &str, v: &Val) -> Result<(), Error> {
        let uri = space(prefix);
        let same = match v {
            Val::Text(t) => self.texts(uri, name) == [t.clone()],
            Val::Lang(t) => self.texts(uri, name).first() == Some(t),
            Val::Bag(l) | Val::Seq(l) => &self.texts(uri, name) == l,
        };
        if same {
            return Ok(());
        }
        // The other languages of a text stay, unless they are only a copy of the old main text.
        let mut others = Vec::new();
        if let Val::Lang(_) = v {
            let old = self.text(uri, name);
            for (s, d) in self.each() {
                for p in d.els().filter(|e| e.is(&s, uri, name)) {
                    for li in p.els().flat_map(El::els) {
                        let lang = li.attrs.iter().find(|a| a.0 == "xml:lang").map(|a| a.1.clone());
                        if lang.as_deref().is_some_and(|l| l != "x-default") && Some(li.text()) != old {
                            others.push(li.clone());
                        }
                    }
                }
            }
        }
        self.remove(|s, n| s == uri && n == name);
        self.put(prefix, |q, rdf| {
            let li = |t: &str| El { name: format!("{rdf}:li"), attrs: vec![], kids: vec![Node::Raw(escape(t))] };
            let list = |kind: &str, v: Vec<El>| {
                let e =
                    El { name: format!("{rdf}:{kind}"), attrs: vec![], kids: v.into_iter().map(Node::El).collect() };
                vec![Node::El(e)]
            };
            let kids = match v {
                Val::Text(t) => vec![Node::Raw(escape(t))],
                Val::Bag(l) => list("Bag", l.iter().map(|t| li(t)).collect()),
                Val::Seq(l) => list("Seq", l.iter().map(|t| li(t)).collect()),
                Val::Lang(t) => {
                    let mut main = li(t);
                    main.attrs.push(("xml:lang".into(), "x-default".into()));
                    list("Alt", std::iter::once(main).chain(others).collect())
                }
            };
            El { name: format!("{q}:{name}"), attrs: vec![], kids }
        })
    }

    /// Add an element to the first description. `make` gets the short names for `prefix` and for RDF.
    fn put(&mut self, prefix: &str, make: impl FnOnce(&str, &str) -> El) -> Result<(), Error> {
        let uri = space(prefix);
        let (scope, rdf) = self.rdf_mut().ok_or(Error::Damaged("the XMP text has no RDF part"))?;
        if !rdf.els().any(|_| true) {
            let p = short(&scope, RDF).unwrap_or_default();
            let about = (format!("{p}:about"), String::new());
            rdf.kids.push(Node::El(El { name: format!("{p}:Description"), attrs: vec![about], kids: vec![] }));
        }
        let d = rdf.kids.iter_mut().find_map(|n| if let Node::El(e) = n { Some(e) } else { None });
        let d = d.ok_or(Error::Damaged("the XMP text has no description"))?;
        let mut s = enter(&scope, d);
        let q = declare(d, &mut s, prefix, uri);
        let r = short(&s, RDF).ok_or(Error::Unsupported("the XMP text is written in an unusual way"))?;
        if !matches!(d.kids.last(), Some(Node::Raw(r)) if r.ends_with('\n')) {
            d.kids.push(Node::Raw("\n".into()));
        }
        d.kids.push(Node::El(make(&q, &r)));
        d.kids.push(Node::Raw("\n".into()));
        Ok(())
    }

    /// The frames around faces that are in it.
    pub fn regions(&self) -> Vec<Region> {
        let mwg = space("mwg-rs");
        let mut out = Vec::new();
        for (s, d) in self.each() {
            for info in d.els().filter(|e| e.is(&s, mwg, "Regions")) {
                let (si, info) = body(&s, info);
                for list in info.els().filter(|e| e.is(&si, mwg, "RegionList")) {
                    let sl = enter(&si, list);
                    for bag in list.els() {
                        let sb = enter(&sl, bag);
                        for li in bag.els().filter(|e| e.is(&sb, RDF, "li")) {
                            let (s, r) = body(&sb, li);
                            let name = field(&s, r, mwg, "Name").unwrap_or_default();
                            let area = r.els().find(|e| e.is(&s, mwg, "Area")).and_then(|a| {
                                let (s, a) = body(&s, a);
                                let n = |k| field(&s, a, space("stArea"), k)?.trim().parse::<f64>().ok();
                                Some([n("x")?, n("y")?, n("w")?, n("h")?])
                            });
                            out.push(Region { name, area });
                        }
                    }
                }
            }
        }
        out
    }

    /// Add frames around faces; those that are there stay. `size`: the stored picture in pixels.
    pub fn add_regions(&mut self, new: &[Region], size: Option<(u32, u32)>) -> Result<(), Error> {
        let mwg = space("mwg-rs");
        if !self.has(mwg, "Regions") {
            self.put("mwg-rs", |q, rdf| {
                let res = |name: &str, kids: Vec<Node>| El {
                    name: format!("{q}:{name}"),
                    attrs: vec![(format!("{rdf}:parseType"), "Resource".into())],
                    kids,
                };
                let mut kids = Vec::new();
                if let Some((w, h)) = size {
                    let mut e = res("AppliedToDimensions", vec![]);
                    e.attrs = vec![
                        ("xmlns:stDim".into(), space("stDim").into()),
                        ("stDim:w".into(), w.to_string()),
                        ("stDim:h".into(), h.to_string()),
                        ("stDim:unit".into(), "pixel".into()),
                    ];
                    kids.push(Node::El(e));
                }
                let bag = El { name: format!("{rdf}:Bag"), ..Default::default() };
                kids.push(Node::El(El { name: format!("{q}:RegionList"), attrs: vec![], kids: vec![Node::El(bag)] }));
                res("Regions", kids)
            })?;
        }
        const ODD: Error = Error::Unsupported("the face frames in the photo are written in an unusual way");
        let (scope, rdf) = self.rdf_mut().ok_or(ODD)?;
        fn go<'a>(e: &'a mut El, scope: &Scope, path: &[(&str, &str)]) -> Option<(Scope, &'a mut El)> {
            let s = enter(scope, e);
            let Some(((sp, n), rest)) = path.split_first() else { return Some((s, e)) };
            for k in &mut e.kids {
                let Node::El(k) = k else { continue };
                // A structure may have an rdf:Description of its own around its fields.
                if k.is(&s, sp, n) {
                    return go(k, &s, rest);
                }
                if k.is(&s, RDF, "Description")
                    && let Some(x) = go(k, &s, path)
                {
                    return Some(x);
                }
            }
            None
        }
        let path = [(mwg, "Regions"), (mwg, "RegionList"), (RDF, "Bag")];
        let seq = [(mwg, "Regions"), (mwg, "RegionList"), (RDF, "Seq")];
        let use_seq = go(rdf, &scope, &path).is_none();
        let (s, bag) = go(rdf, &scope, if use_seq { &seq } else { &path }).ok_or(ODD)?;
        let (q, r) = (short(&s, mwg).ok_or(ODD)?, short(&s, RDF).ok_or(ODD)?);
        for x in new {
            let mut kids = Vec::new();
            if let Some([a, b, c, d]) = x.area {
                let at = |k: &str, v: f64| (format!("stArea:{k}"), format!("{v:.6}"));
                kids.push(Node::El(El {
                    name: format!("{q}:Area"),
                    attrs: vec![
                        ("xmlns:stArea".into(), space("stArea").into()),
                        at("x", a),
                        at("y", b),
                        at("w", c),
                        at("h", d),
                        ("stArea:unit".into(), "normalized".into()),
                    ],
                    kids: vec![],
                }));
            }
            for (k, v) in [("Name", x.name.as_str()), ("Type", "Face")] {
                kids.push(Node::El(El { name: format!("{q}:{k}"), attrs: vec![], kids: vec![Node::Raw(escape(v))] }));
            }
            let attrs = vec![(format!("{r}:parseType"), "Resource".into())];
            bag.kids.push(Node::El(El { name: format!("{r}:li"), attrs, kids }));
        }
        Ok(())
    }

    /// No information left?
    pub fn is_empty(&self) -> bool {
        self.each().iter().all(|(s, d)| {
            d.els().next().is_none()
                && d.attrs.iter().all(|a| {
                    let sp = resolve(s, &a.0, true).0;
                    sp == XMLNS || sp == RDF || sp.is_empty()
                })
        })
    }

    pub fn finish(&self) -> Vec<u8> {
        let mut o = String::new();
        self.nodes.iter().for_each(|n| write(n, &mut o));
        o.into_bytes()
    }
}

impl Default for Xmp {
    fn default() -> Self {
        Self::new()
    }
}

/// The element that holds the fields of a structure.
fn body<'a>(s: &Scope, e: &'a El) -> (Scope, &'a El) {
    let inner = enter(s, e);
    match e.els().next().filter(|d| d.is(&inner, RDF, "Description")) {
        Some(d) => (enter(&inner, d), d),
        None => (inner, e),
    }
}

fn field(s: &Scope, e: &El, space: &str, name: &str) -> Option<String> {
    let a = e.attrs.iter().find(|a| resolve(s, &a.0, true) == (space, name)).map(|a| unescape(&a.1));
    a.or_else(|| e.els().find(|x| x.is(s, space, name)).map(El::text))
}

/// The short name that stands for this address here.
fn short(s: &Scope, uri: &str) -> Option<String> {
    s.iter()
        .rev()
        .find(|x| x.1 == uri && !x.0.is_empty() && resolve(s, &format!("{}:x", x.0), false).0 == uri)
        .map(|x| x.0.clone())
}

fn declare(d: &mut El, s: &mut Scope, prefix: &str, uri: &str) -> String {
    if let Some(p) = short(s, uri) {
        return p;
    }
    let mut p = prefix.to_string();
    let mut n = 1;
    while s.iter().any(|x| x.0 == p) {
        n += 1;
        p = format!("{prefix}{n}");
    }
    d.attrs.push((format!("xmlns:{p}"), uri.into()));
    s.push((p.clone(), uri.into()));
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    const DC: &str = "http://purl.org/dc/elements/1.1/";

    fn doc(inner: &str) -> String {
        format!(
            "<?xpacket begin='' id='W5M0'?><x:xmpmeta xmlns:x='adobe:ns:meta/'><r:RDF xmlns:r='{RDF}'>{inner}</r:RDF>\
             </x:xmpmeta>\n   \n<?xpacket end='w'?>"
        )
    }

    #[test]
    fn set_read_and_remove_in_every_form() {
        // As attribute, as element, under another short name, in two descriptions.
        let forms = [
            "<r:Description r:about='' xmlns:p='http://ns.adobe.com/photoshop/1.0/' p:City='Old &amp; Town' p:State='S'/>",
            "<r:Description r:about='' xmlns:zz='http://ns.adobe.com/photoshop/1.0/'><zz:City>Old &#38; Town</zz:City><zz:State>S</zz:State></r:Description>",
            "<r:Description r:about=''/><r:Description><City xmlns='http://ns.adobe.com/photoshop/1.0/'>Old &amp; Town</City><q:State xmlns:q='http://ns.adobe.com/photoshop/1.0/'>S</q:State></r:Description>",
        ];
        let ps = space("photoshop");
        for f in forms {
            let mut x = Xmp::parse(doc(f).as_bytes()).unwrap();
            assert_eq!(x.text(ps, "City").as_deref(), Some("Old & Town"), "{f}");
            x.set("photoshop", "City", &Val::Text("Zürich <\"1\">".into())).unwrap();
            let y = Xmp::parse(&x.finish()).unwrap();
            assert_eq!(y.texts(ps, "City"), ["Zürich <\"1\">"], "{f}");
            assert_eq!(y.text(ps, "State").as_deref(), Some("S"));
            x.remove(|s, _| s == ps);
            assert!(!String::from_utf8(x.finish()).unwrap().contains("Town") && x.is_empty(), "{f}");
        }
    }

    #[test]
    fn what_is_not_changed_stays_letter_for_letter() {
        let odd = "<r:Description r:about='' xmlns:a='urn:a'><a:Thing r:parseType='Resource'><a:b>1 &gt; 0 &#x1F600;</a:b><!-- note --></a:Thing></r:Description>";
        let mut x = Xmp::parse(doc(odd).as_bytes()).unwrap();
        x.set("xmp", "Rating", &Val::Text("3".into())).unwrap();
        let t = String::from_utf8(x.finish()).unwrap();
        assert!(t.contains("<a:b>1 &gt; 0 &#x1F600;</a:b><!-- note --></a:Thing>"), "{t}");
        let before = t.clone();
        x.set("xmp", "Rating", &Val::Text("3".into())).unwrap();
        assert_eq!(String::from_utf8(x.finish()).unwrap(), before, "the same value changes nothing");
    }

    #[test]
    fn lists_and_languages() {
        let mut x = Xmp::new();
        x.set("dc", "subject", &Val::Bag(vec!["sea".into(), "a & b".into()])).unwrap();
        x.set("dc", "title", &Val::Lang("Beach".into())).unwrap();
        let mut y = Xmp::parse(&x.finish()).unwrap();
        assert_eq!(y.texts(DC, "subject"), ["sea", "a & b"]);
        assert_eq!(y.text(DC, "title").as_deref(), Some("Beach"));
        y.set("dc", "subject", &Val::Bag(vec!["sea".into()])).unwrap();
        assert_eq!(y.texts(DC, "subject"), ["sea"]);
        let two = "<r:Description xmlns:dc='http://purl.org/dc/elements/1.1/'><dc:title><r:Alt><r:li xml:lang='de-DE'>Strand</r:li><r:li xml:lang='x-default'>Beach</r:li><r:li xml:lang='en-US'>Beach</r:li></r:Alt></dc:title></r:Description>";
        let mut x = Xmp::parse(doc(two).as_bytes()).unwrap();
        x.set("dc", "title", &Val::Lang("Harbour".into())).unwrap();
        assert_eq!(x.texts(DC, "title"), ["Harbour", "Strand"], "the German text stays, the copy goes");
    }

    #[test]
    fn frames_around_faces() {
        let mut x = Xmp::new();
        let r = |n: &str, a: f64| Region { name: n.into(), area: Some([a, 0.5, 0.1, 0.2]) };
        x.add_regions(&[r("Ann <3", 0.25)], Some((4000, 3000))).unwrap();
        x.add_regions(&[r("Bob", 0.75)], None).unwrap();
        let y = Xmp::parse(&x.finish()).unwrap();
        assert_eq!(y.regions(), [r("Ann <3", 0.25), r("Bob", 0.75)]);
        // The other common way to write the same: a description inside each structure.
        let m = space("mwg-rs");
        let other = format!(
            "<r:Description xmlns:m='{m}' xmlns:s='{}'><m:Regions><r:Description><m:RegionList><r:Bag><r:li><r:Description m:Name='Old' m:Type='Face'><m:Area s:x='0.1' s:y='0.2' s:w='0.3' s:h='0.4'/></r:Description></r:li></r:Bag></m:RegionList></r:Description></m:Regions></r:Description>",
            space("stArea")
        );
        let mut x = Xmp::parse(doc(&other).as_bytes()).unwrap();
        assert_eq!(x.regions(), [Region { name: "Old".into(), area: Some([0.1, 0.2, 0.3, 0.4]) }]);
        x.add_regions(&[r("New", 0.5)], Some((1, 1))).unwrap();
        assert_eq!(x.regions().len(), 2);
    }

    #[test]
    fn damaged_text_never_crashes() {
        for bad in
            ["", "<a>", "<a></b>", "<a b=1/>", "<a b='1' b='2'/>", "plain", "<!DOCTYPE x><x/>", "</a>", "<", "<a b='"]
        {
            assert!(Xmp::parse(bad.as_bytes()).is_err(), "{bad}");
        }
        let undeclared = doc("<r:Description r:about='' dc:title='x'/>");
        assert!(Xmp::parse(undeclared.as_bytes()).is_err(), "a short name without an address");
        assert!(Xmp::parse(&b"\xff\xfe<\0"[..]).is_err());
        assert!(Xmp::parse("<a>".repeat(5000).as_bytes()).is_err(), "too deep");
        let good = {
            let mut x = Xmp::new();
            x.add_regions(&[Region { name: "Zoë".into(), area: Some([0.1; 4]) }], Some((1, 2))).unwrap();
            x.finish()
        };
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        for i in 0..20_000 {
            let mut d = good.clone();
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let at = x as usize % d.len();
            d[at] = (x >> 40) as u8;
            if i % 7 == 0 {
                d.truncate(at);
            }
            if let Ok(mut p) = Xmp::parse(&d) {
                let _ = (p.regions(), p.set("dc", "title", &Val::Lang("x".into())));
                let _ = p.add_regions(&[Region::default()], None);
                assert!(Xmp::parse(&p.finish()).is_ok());
            }
        }
    }
}
