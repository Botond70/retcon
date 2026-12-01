//! HAL documents with typed link relations, rendered as JSON (`application/hal+json`,
//! draft-kelly-json-hal) or XML (`application/hal+xml`, after draft-michaud-xml-hal).

use serde::Serialize;
use serde_json::{Map, Value, json};

/// Link relations. IANA-registered relations are variants, so a typo is a compile
/// error; relations without a registered equivalent go through the `rc:` CURIE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rel {
    SelfLink,
    Collection,
    Item,
    Up,
    Author,
    Edit,
    Related,
    Via,
    First,
    Prev,
    Next,
    Last,
    Original,
    TimeGate,
    TimeMap,
    Memento,
    VersionHistory,
    LatestVersion,
    PredecessorVersion,
    SuccessorVersion,
    ServiceDesc,
    ServiceDoc,
    /// Extension relation, expanded through the `rc` CURIE to `/docs/rels/{rel}`.
    Rc(&'static str),
}

impl Rel {
    pub fn name(self) -> String {
        match self {
            Rel::SelfLink => "self",
            Rel::Collection => "collection",
            Rel::Item => "item",
            Rel::Up => "up",
            Rel::Author => "author",
            Rel::Edit => "edit",
            Rel::Related => "related",
            Rel::Via => "via",
            Rel::First => "first",
            Rel::Prev => "prev",
            Rel::Next => "next",
            Rel::Last => "last",
            Rel::Original => "original",
            Rel::TimeGate => "timegate",
            Rel::TimeMap => "timemap",
            Rel::Memento => "memento",
            Rel::VersionHistory => "version-history",
            Rel::LatestVersion => "latest-version",
            Rel::PredecessorVersion => "predecessor-version",
            Rel::SuccessorVersion => "successor-version",
            Rel::ServiceDesc => "service-desc",
            Rel::ServiceDoc => "service-doc",
            Rel::Rc(name) => return format!("rc:{name}"),
        }
        .to_owned()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Link {
    pub href: String,
    pub title: Option<String>,
    pub name: Option<String>,
    pub media_type: Option<&'static str>,
}

impl Link {
    pub fn new(href: impl Into<String>) -> Self {
        Self { href: href.into(), ..Default::default() }
    }
    pub fn title(mut self, t: impl Into<String>) -> Self {
        self.title = Some(t.into());
        self
    }
    pub fn name(mut self, n: impl Into<String>) -> Self {
        self.name = Some(n.into());
        self
    }
    pub fn media_type(mut self, t: &'static str) -> Self {
        self.media_type = Some(t);
        self
    }

    fn to_json(&self) -> Value {
        let mut o = Map::new();
        o.insert("href".into(), json!(self.href));
        if let Some(t) = &self.title {
            o.insert("title".into(), json!(t));
        }
        if let Some(n) = &self.name {
            o.insert("name".into(), json!(n));
        }
        if let Some(t) = self.media_type {
            o.insert("type".into(), json!(t));
        }
        Value::Object(o)
    }
}

impl From<String> for Link {
    fn from(href: String) -> Self {
        Link::new(href)
    }
}

impl From<&str> for Link {
    fn from(href: &str) -> Self {
        Link::new(href)
    }
}

struct LinkGroup {
    rel: Rel,
    links: Vec<Link>,
    always_array: bool,
}

#[derive(Default)]
pub struct Hal {
    props: Map<String, Value>,
    links: Vec<LinkGroup>,
    embedded: Vec<(String, Vec<Hal>)>,
}

impl Hal {
    pub fn new(self_href: impl Into<String>) -> Self {
        Self::default().link(Rel::SelfLink, self_href.into())
    }

    /// A resource object without a `self` link (e.g. an embedded relationship).
    pub fn anonymous() -> Self {
        Self::default()
    }

    pub fn prop(mut self, key: &str, value: impl Serialize) -> Self {
        self.props.insert(key.into(), serde_json::to_value(value).expect("prop serializes"));
        self
    }

    pub fn link(mut self, rel: Rel, link: impl Into<Link>) -> Self {
        let link = link.into();
        match self.links.iter_mut().find(|g| g.rel == rel) {
            Some(g) => g.links.push(link),
            None => self.links.push(LinkGroup { rel, links: vec![link], always_array: false }),
        }
        self
    }

    pub fn link_if(self, cond: bool, rel: Rel, link: impl Into<Link>) -> Self {
        if cond { self.link(rel, link) } else { self }
    }

    /// Links that are always rendered as an array, even with zero or one element.
    pub fn links(mut self, rel: Rel, links: Vec<Link>) -> Self {
        self.links.retain(|g| g.rel != rel);
        self.links.push(LinkGroup { rel, links, always_array: true });
        self
    }

    pub fn embed(mut self, name: &str, items: Vec<Hal>) -> Self {
        self.embedded.push((name.into(), items));
        self
    }

    fn uses_curie(&self) -> bool {
        self.links.iter().any(|g| matches!(g.rel, Rel::Rc(_)))
            || self.embedded.iter().any(|(_, items)| items.iter().any(Hal::uses_curie))
    }

    fn self_href(&self) -> Option<&str> {
        self.links
            .iter()
            .find(|g| g.rel == Rel::SelfLink)
            .and_then(|g| g.links.first())
            .map(|l| l.href.as_str())
    }

    pub fn to_json(&self) -> Value {
        self.to_json_inner(true)
    }

    fn to_json_inner(&self, root: bool) -> Value {
        let mut links = Map::new();
        if root && self.uses_curie() {
            links.insert(
                "curies".into(),
                json!([{ "name": "rc", "href": "/docs/rels/{rel}", "templated": true }]),
            );
        }
        for g in &self.links {
            let v = if g.always_array || g.links.len() > 1 {
                Value::Array(g.links.iter().map(Link::to_json).collect())
            } else {
                g.links[0].to_json()
            };
            links.insert(g.rel.name(), v);
        }
        let mut o = Map::new();
        if !links.is_empty() {
            o.insert("_links".into(), Value::Object(links));
        }
        for (k, v) in &self.props {
            o.insert(k.clone(), v.clone());
        }
        if !self.embedded.is_empty() {
            let mut e = Map::new();
            for (name, items) in &self.embedded {
                e.insert(
                    name.clone(),
                    Value::Array(items.iter().map(|i| i.to_json_inner(false)).collect()),
                );
            }
            o.insert("_embedded".into(), Value::Object(e));
        }
        Value::Object(o)
    }

    pub fn to_xml(&self) -> String {
        let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        self.write_xml(&mut s, None, 0, true);
        s
    }

    fn write_xml(&self, s: &mut String, rel: Option<&str>, depth: usize, root: bool) {
        let pad = "  ".repeat(depth);
        s.push_str(&pad);
        s.push_str("<resource");
        if let Some(r) = rel {
            s.push_str(&format!(" rel=\"{}\"", xml_escape(r)));
        }
        if let Some(h) = self.self_href() {
            s.push_str(&format!(" href=\"{}\"", xml_escape(h)));
        }
        s.push_str(">\n");
        let inner = "  ".repeat(depth + 1);
        if root && self.uses_curie() {
            s.push_str(&format!(
                "{inner}<link rel=\"curies\" name=\"rc\" href=\"/docs/rels/{{rel}}\" templated=\"true\"/>\n"
            ));
        }
        for g in self.links.iter().filter(|g| g.rel != Rel::SelfLink) {
            for l in &g.links {
                s.push_str(&format!(
                    "{inner}<link rel=\"{}\" href=\"{}\"",
                    xml_escape(&g.rel.name()),
                    xml_escape(&l.href)
                ));
                if let Some(t) = &l.title {
                    s.push_str(&format!(" title=\"{}\"", xml_escape(t)));
                }
                if let Some(n) = &l.name {
                    s.push_str(&format!(" name=\"{}\"", xml_escape(n)));
                }
                if let Some(t) = l.media_type {
                    s.push_str(&format!(" type=\"{t}\""));
                }
                s.push_str("/>\n");
            }
        }
        for (k, v) in &self.props {
            write_value(s, k, v, depth + 1);
        }
        for (name, items) in &self.embedded {
            for i in items {
                i.write_xml(s, Some(name), depth + 1, false);
            }
        }
        s.push_str(&pad);
        s.push_str("</resource>\n");
    }
}

fn write_value(s: &mut String, name: &str, v: &Value, depth: usize) {
    let pad = "  ".repeat(depth);
    match v {
        Value::Null => s.push_str(&format!("{pad}<{name}/>\n")),
        Value::Bool(_) | Value::Number(_) => s.push_str(&format!("{pad}<{name}>{v}</{name}>\n")),
        Value::String(t) => s.push_str(&format!("{pad}<{name}>{}</{name}>\n", xml_escape(t))),
        Value::Array(items) => {
            s.push_str(&format!("{pad}<{name}>\n"));
            for i in items {
                write_value(s, "item", i, depth + 1);
            }
            s.push_str(&format!("{pad}</{name}>\n"));
        }
        Value::Object(o) => {
            s.push_str(&format!("{pad}<{name}>\n"));
            for (k, v) in o {
                write_value(s, k, v, depth + 1);
            }
            s.push_str(&format!("{pad}</{name}>\n"));
        }
    }
}

pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\n' | '\r' | '\t') => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hal_json_shape() {
        let h = Hal::new("/worlds/1")
            .prop("name", "Ashfall")
            .link(Rel::Rc("entries"), "/worlds/1/entries")
            .links(Rel::Related, vec![])
            .embed("x", vec![Hal::new("/a")]);
        let v = h.to_json();
        assert_eq!(v["_links"]["self"]["href"], "/worlds/1");
        assert_eq!(v["_links"]["curies"][0]["name"], "rc");
        assert!(v["_links"]["related"].is_array());
        assert_eq!(v["_embedded"]["x"][0]["_links"]["self"]["href"], "/a");
        let x = h.to_xml();
        assert!(x.contains("<resource href=\"/worlds/1\">"));
        assert!(x.contains("<name>Ashfall</name>"));
    }
}
