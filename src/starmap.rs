//! `/starmap` — skills/memory/agents graph, built natively from the local
//! Lobotomy Labs tree: profiles (`~/.lobotomy/profiles/*`), the shared skill library
//! (`~/.agents/skills`), profile-local skills, and memory notes
//! (`~/.lobotomy/memories/*.md`, profile `memories/MEMORY.md`).
//!
//! No gateway, no plugin: the graph is scanned from disk, edges are the
//! declared `related_skills` links in skill frontmatter, agent ownership of
//! profile-local skills and memory notes, and lexical skill↔memory links.
//! The terminal map is a deterministic ASCII ring layout; totals always count
//! every scanned node even when the map draws a capped subset.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Usage line for every `/starmap` verb.
pub const USAGE: &str = "usage: /starmap [all|agents|skills|memory|links] [query]";
/// Most skill files read (deterministic cap; the rest are counted as omitted).
pub const MAX_SKILL_FILES: usize = 6000;
/// Most nodes drawn on the ASCII map.
pub const MAX_DRAWN: usize = 120;
/// Largest memory body kept per note (characters).
const MAX_MEMORY_CHARS: usize = 400;
/// Map grid size in terminal cells.
const MAP_W: usize = 64;
const MAP_H: usize = 14;

/// Which slice of the graph to print.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// Overview: map, clusters, legend.
    All,
    /// Agents with model, skill and memory counts.
    Agents,
    /// Skills by category (or query matches).
    Skills,
    /// Memory notes.
    Memory,
    /// Edges between nodes.
    Links,
}

impl View {
    /// Lowercase verb name.
    pub fn as_str(self) -> &'static str {
        match self {
            View::All => "all",
            View::Agents => "agents",
            View::Skills => "skills",
            View::Memory => "memory",
            View::Links => "links",
        }
    }

    /// Parse a view verb.
    pub fn parse(s: &str) -> Option<View> {
        match s {
            "all" => Some(View::All),
            "agents" => Some(View::Agents),
            "skills" => Some(View::Skills),
            "memory" => Some(View::Memory),
            "links" => Some(View::Links),
            _ => None,
        }
    }
}

/// One parsed `/starmap` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    /// Graph slice to print.
    pub view: View,
    /// Optional case-insensitive filter applied to labels and details.
    pub query: Option<String>,
}

/// Parse the text after `/starmap`.
pub fn parse(arg: &str) -> Result<Action, String> {
    let tokens: Vec<&str> = arg.split_whitespace().collect();
    if tokens.is_empty() {
        return Ok(Action { view: View::All, query: None });
    }
    let view = View::parse(tokens[0]).ok_or_else(|| format!("unknown /starmap view {}\n{USAGE}", tokens[0]))?;
    let rest = tokens[1..].join(" ");
    Ok(Action { view, query: if rest.is_empty() { None } else { Some(rest) } })
}

/// What a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A profile (agent).
    Agent,
    /// A SKILL.md skill.
    Skill,
    /// A memory note entry.
    Memory,
}

/// One graph node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Stable identity (kind-prefixed).
    pub id: String,
    /// Display name.
    pub label: String,
    /// Node kind.
    pub kind: Kind,
    /// Skill category or owner profile.
    pub category: String,
    /// Short detail line (model, description, memory body).
    pub detail: String,
}

/// One undirected edge kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeKind {
    /// Agent owns a profile-local skill.
    AgentSkill,
    /// Agent owns a memory note.
    AgentMemory,
    /// Declared `related_skills` link between two skills.
    Related,
    /// Lexical link between a skill and a memory note.
    Lexical,
}

impl EdgeKind {
    /// Short tag for the `links` view.
    pub fn tag(self) -> &'static str {
        match self {
            EdgeKind::AgentSkill => "agent → skill",
            EdgeKind::AgentMemory => "agent → memory",
            EdgeKind::Related => "skill ─ skill",
            EdgeKind::Lexical => "skill ~ memory",
        }
    }
}

/// One graph edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    /// Source node index.
    pub from: usize,
    /// Target node index.
    pub to: usize,
    /// Edge kind.
    pub kind: EdgeKind,
}

/// A scanned graph.
#[derive(Debug, Clone, Default)]
pub struct Graph {
    /// All nodes, sorted agents → skills → memory by label.
    pub nodes: Vec<Node>,
    /// All edges.
    pub edges: Vec<Edge>,
    /// Number of SKILL.md files not read because of [`MAX_SKILL_FILES`].
    pub skills_omitted: usize,
}

impl Graph {
    /// Count nodes of one kind.
    pub fn count(&self, kind: Kind) -> usize {
        self.nodes.iter().filter(|n| n.kind == kind).count()
    }
}

/// Read the `model.default` / `model.provider` pair from a Lobotomy Labs `config.yaml`.
fn read_model(cfg: &Path) -> String {
    let Ok(text) = fs::read_to_string(cfg) else {
        return String::new();
    };
    let mut in_model = false;
    let mut provider = String::new();
    let mut default = String::new();
    for line in text.lines() {
        if !line.starts_with(' ') && !line.starts_with('\t') {
            in_model = line.trim_start().starts_with("model:");
            continue;
        }
        if !in_model {
            continue;
        }
        let t = line.trim();
        if let Some(v) = t.strip_prefix("provider:") {
            provider = v.trim().trim_matches('"').trim_matches('\'').to_string();
        } else if let Some(v) = t.strip_prefix("default:") {
            default = v.trim().trim_matches('"').trim_matches('\'').to_string();
        }
    }
    match (default.is_empty(), provider.is_empty()) {
        (false, false) => format!("{default} via {provider}"),
        (false, true) => default,
        _ => String::new(),
    }
}

/// Read the first `description:` line from a `profile.yaml`.
fn read_description(file: &Path) -> String {
    let Ok(text) = fs::read_to_string(file) else {
        return String::new();
    };
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("description:") {
            let v = v.trim().trim_matches('"').trim_matches('\'').trim_end_matches(':');
            if !v.is_empty() {
                return truncate(v, 80);
            }
        }
    }
    String::new()
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn first_line(s: &str, max: usize) -> String {
    let line = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    truncate(line, max)
}

/// Frontmatter fields we care about.
#[derive(Default)]
struct Front {
    name: String,
    description: String,
    category: String,
    related: Vec<String>,
}

/// Parse a SKILL.md frontmatter block (between the first two `---` lines).
fn parse_frontmatter(text: &str) -> Front {
    let mut front = Front::default();
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return front;
    }
    let mut in_related_block = false;
    for line in lines {
        let t = line.trim();
        if t == "---" {
            break;
        }
        if in_related_block {
            if let Some(item) = t.strip_prefix("- ") {
                let name = item.trim().trim_matches('"').trim_matches('\'').to_string();
                if !name.is_empty() {
                    front.related.push(name);
                }
                continue;
            }
            in_related_block = false;
        }
        if let Some(v) = t.strip_prefix("name:") {
            front.name = v.trim().trim_matches('"').trim_matches('\'').to_string();
        } else if let Some(v) = t.strip_prefix("description:") {
            front.description = truncate(v.trim().trim_matches('"').trim_matches('\''), 90);
        } else if let Some(v) = t.strip_prefix("category:") {
            front.category = v.trim().trim_matches('"').trim_matches('\'').to_string();
        } else if let Some(v) = t.strip_prefix("related_skills:") {
            let v = v.trim();
            if let Some(inner) = v.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                for item in inner.split(',') {
                    let name = item.trim().trim_matches('"').trim_matches('\'').to_string();
                    if !name.is_empty() {
                        front.related.push(name);
                    }
                }
            } else if v.is_empty() {
                in_related_block = true;
            }
        }
    }
    front
}

/// Recursively collect `SKILL.md` files under a skills root.
fn collect_skill_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 6 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            collect_skill_files(&p, depth + 1, out);
        } else if p.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
            out.push(p);
        }
    }
}

/// Split a markdown memory file into entries separated by `§` lines.
fn memory_entries(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t == "§" || t.starts_with("§ ") {
            if !cur.is_empty() {
                out.push(cur.join("\n"));
                cur.clear();
            }
            let rest = t.trim_start_matches('§').trim();
            if !rest.is_empty() {
                cur.push(rest);
            }
        } else {
            cur.push(line);
        }
    }
    if !cur.is_empty() {
        out.push(cur.join("\n"));
    }
    out.into_iter().map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect()
}

/// Scan the local tree under `home` into a graph.
pub fn build(home: &Path) -> Graph {
    let mut graph = Graph::default();
    let lobotomy = home.join(".lobotomy");
    let shared_skills = home.join(".agents").join("skills");
    let profiles_dir = lobotomy.join("profiles");

    // Agents: the default profile lives at ~/.lobotomy, others under profiles/.
    let mut agents: Vec<(String, PathBuf)> = vec![("default".to_string(), lobotomy.clone())];
    if let Ok(rd) = fs::read_dir(&profiles_dir) {
        let mut names: Vec<String> = rd
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| !n.starts_with('.'))
            .collect();
        names.sort();
        for name in names {
            let dir = profiles_dir.join(&name);
            agents.push((name, dir));
        }
    }
    agents.sort();
    let mut agent_index: BTreeMap<String, usize> = BTreeMap::new();
    for (name, dir) in &agents {
        let model = read_model(&dir.join("config.yaml"));
        let mut detail = read_description(&dir.join("profile.yaml"));
        if !model.is_empty() {
            if !detail.is_empty() {
                detail.push_str(" · ");
            }
            detail.push_str(&model);
        }
        let idx = graph.nodes.len();
        agent_index.insert(name.clone(), idx);
        graph.nodes.push(Node {
            id: format!("agent:{name}"),
            label: name.clone(),
            kind: Kind::Agent,
            category: "agent".to_string(),
            detail,
        });
    }

    // Skills: shared library (owned by default) plus profile-local skills.
    let mut skill_files: Vec<(String, PathBuf, PathBuf)> = Vec::new();
    let push_root = |owner: &str, root: PathBuf, out: &mut Vec<(String, PathBuf, PathBuf)>| {
        if !root.is_dir() {
            return;
        }
        let mut files = Vec::new();
        collect_skill_files(&root, 0, &mut files);
        for f in files {
            out.push((owner.to_string(), root.clone(), f));
        }
    };
    push_root("default", shared_skills.clone(), &mut skill_files);
    for (name, dir) in &agents {
        if name == "default" {
            continue;
        }
        push_root(name, dir.join("skills"), &mut skill_files);
    }
    skill_files.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
    if skill_files.len() > MAX_SKILL_FILES {
        graph.skills_omitted = skill_files.len() - MAX_SKILL_FILES;
        skill_files.truncate(MAX_SKILL_FILES);
    }

    // (node index, owner profile, related skill names)
    let mut skill_meta: Vec<(usize, String, Vec<String>)> = Vec::new();
    let mut skill_by_name: BTreeMap<String, usize> = BTreeMap::new();
    for (owner, root, path) in &skill_files {
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        let front = parse_frontmatter(&text);
        let rel = path.strip_prefix(root).unwrap_or(path);
        let mut comps = rel.components();
        // <category>/<skill>/SKILL.md has a category directory; <skill>/SKILL.md does not.
        let dir_cat = {
            let first = comps.next().map(|c| c.as_os_str().to_string_lossy().to_string());
            let _second = comps.next();
            let third = comps.next();
            if third.is_some() { first.unwrap_or_default() } else { String::new() }
        };
        let label = if front.name.is_empty() {
            path.parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "skill".to_string())
        } else {
            front.name.clone()
        };
        let category = if !front.category.is_empty() {
            front.category.clone()
        } else if !dir_cat.is_empty() {
            dir_cat
        } else {
            "general".to_string()
        };
        if skill_by_name.contains_key(&label) {
            continue;
        }
        let idx = graph.nodes.len();
        skill_by_name.insert(label.clone(), idx);
        let detail = if owner == "default" {
            front.description.clone()
        } else {
            let mut d = format!("@{owner}");
            if !front.description.is_empty() {
                d.push_str(" · ");
                d.push_str(&front.description);
            }
            d
        };
        graph.nodes.push(Node {
            id: format!("skill:{category}/{label}"),
            label,
            kind: Kind::Skill,
            category: category.clone(),
            detail,
        });
        skill_meta.push((idx, owner.clone(), front.related));
        if let Some(&ai) = agent_index.get(owner)
            && owner != "default"
        {
            graph.edges.push(Edge { from: ai, to: idx, kind: EdgeKind::AgentSkill });
        }
    }
    // Default owns the shared library: link it once to the shared skill set.
    if let Some(&ai) = agent_index.get("default") {
        for (idx, owner, _) in &skill_meta {
            if owner == "default" {
                graph.edges.push(Edge { from: ai, to: *idx, kind: EdgeKind::AgentSkill });
            }
        }
    }
    // Declared related_skills links.
    for (idx, _, related) in &skill_meta {
        for name in related {
            if let Some(&other) = skill_by_name.get(name)
                && other != *idx
            {
                let (a, b) = if *idx < other { (*idx, other) } else { (other, *idx) };
                if !graph.edges.iter().any(|e| e.kind == EdgeKind::Related && e.from == a && e.to == b) {
                    graph.edges.push(Edge { from: a, to: b, kind: EdgeKind::Related });
                }
            }
        }
    }

    // Memory notes: default and per-profile MEMORY.md / USER.md.
    let mut mem_roots: Vec<(String, PathBuf)> = vec![("default".to_string(), lobotomy.join("memories"))];
    for (name, dir) in &agents {
        if name != "default" {
            mem_roots.push((name.clone(), dir.join("memories")));
        }
    }
    let mut memory_texts: Vec<(usize, String)> = Vec::new();
    for (owner, root) in &mem_roots {
        for file in ["MEMORY.md", "USER.md"] {
            let path = root.join(file);
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            for entry in memory_entries(&text) {
                let label = first_line(&entry, 48);
                let idx = graph.nodes.len();
                graph.nodes.push(Node {
                    id: format!("memory:{owner}:{file}:{}", graph.count(Kind::Memory) + 1),
                    label,
                    kind: Kind::Memory,
                    category: owner.clone(),
                    detail: truncate(&entry.replace('\n', " "), MAX_MEMORY_CHARS),
                });
                if let Some(&ai) = agent_index.get(owner) {
                    graph.edges.push(Edge { from: ai, to: idx, kind: EdgeKind::AgentMemory });
                }
                memory_texts.push((idx, entry.to_lowercase()));
            }
        }
    }

    // Lexical skill↔memory links: shared significant word, capped per note.
    const STOP: &[&str] = &[
        "about", "after", "always", "before", "build", "every", "first", "never", "other", "place", "should", "still",
        "their", "there", "these", "thing", "those", "under", "using", "where", "which", "while", "would", "write",
        "works", "files", "agent", "lobotomy",
    ];
    for (mi, text) in &memory_texts {
        let words: Vec<&str> =
            text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| w.len() >= 5 && !STOP.contains(w)).collect();
        let mut linked = 0usize;
        for (idx, _, _) in &skill_meta {
            if linked >= 3 {
                break;
            }
            let node = &graph.nodes[*idx];
            let hay = format!("{} {}", node.label.to_lowercase(), node.detail.to_lowercase());
            if words.iter().any(|w| hay.contains(w)) {
                graph.edges.push(Edge { from: *idx, to: *mi, kind: EdgeKind::Lexical });
                linked += 1;
            }
        }
    }

    graph
}

fn matches_query(node: &Node, query: &str) -> bool {
    let q = query.to_lowercase();
    node.label.to_lowercase().contains(&q)
        || node.category.to_lowercase().contains(&q)
        || node.detail.to_lowercase().contains(&q)
}

/// Deterministic ring layout in [-1, 1] for a capped subset of nodes.
fn layout(graph: &Graph, drawn: &[usize]) -> Vec<(f32, f32)> {
    let agents: Vec<usize> = drawn.iter().copied().filter(|&i| graph.nodes[i].kind == Kind::Agent).collect();
    let memories: Vec<usize> = drawn.iter().copied().filter(|&i| graph.nodes[i].kind == Kind::Memory).collect();
    let skills: Vec<usize> = drawn.iter().copied().filter(|&i| graph.nodes[i].kind == Kind::Skill).collect();
    let mut pos = vec![(0.0f32, 0.0f32); drawn.len()];
    let put = |pos: &mut Vec<(f32, f32)>, drawn: &[usize], idx: usize, r: f32, k: usize, n: usize| {
        if let Some(slot) = drawn.iter().position(|&d| d == idx) {
            let a = std::f32::consts::TAU * k as f32 / n.max(1) as f32 - std::f32::consts::FRAC_PI_2;
            pos[slot] = (a.cos() * r, a.sin() * r);
        }
    };
    for (k, &i) in agents.iter().enumerate() {
        put(&mut pos, drawn, i, 0.22, k, agents.len());
    }
    for (k, &i) in memories.iter().enumerate() {
        put(&mut pos, drawn, i, 0.55, k, memories.len());
    }
    for (k, &i) in skills.iter().enumerate() {
        put(&mut pos, drawn, i, 0.9, k, skills.len());
    }
    pos
}

fn draw_map(graph: &Graph, drawn: &[usize], pos: &[(f32, f32)]) -> Vec<String> {
    let mut grid = vec![vec![' '; MAP_W]; MAP_H];
    let cell = |p: (f32, f32)| -> (usize, usize) {
        let c = (((p.0 + 1.0) / 2.0) * (MAP_W - 1) as f32).round().clamp(0.0, (MAP_W - 1) as f32) as usize;
        let r = (((1.0 - p.1) / 2.0) * (MAP_H - 1) as f32).round().clamp(0.0, (MAP_H - 1) as f32) as usize;
        (c, r)
    };
    // Edges as dots between drawn endpoints.
    for e in &graph.edges {
        let (Some(a), Some(b)) = (drawn.iter().position(|&d| d == e.from), drawn.iter().position(|&d| d == e.to))
        else {
            continue;
        };
        let (mut x0, mut y0) = (cell(pos[a]).0 as i32, cell(pos[a]).1 as i32);
        let (x1, y1) = (cell(pos[b]).0 as i32, cell(pos[b]).1 as i32);
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        let mut steps = 0;
        loop {
            if steps > 4 * (MAP_W + MAP_H) {
                break;
            }
            if (x0, y0) != (x1, y1) && grid[y0 as usize][x0 as usize] == ' ' {
                grid[y0 as usize][x0 as usize] = '.';
            }
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
            steps += 1;
        }
    }
    for (slot, &idx) in drawn.iter().enumerate() {
        let (c, r) = cell(pos[slot]);
        grid[r][c] = match graph.nodes[idx].kind {
            Kind::Agent => 'A',
            Kind::Skill => '*',
            Kind::Memory => 'm',
        };
    }
    grid.into_iter().map(|row| row.into_iter().collect::<String>().trim_end().to_string()).collect()
}

/// Pick the nodes to draw: every agent and memory note, then skills spread
/// across categories so the map stays around [`MAX_DRAWN`] nodes.
fn pick_drawn(graph: &Graph, filter: Option<&str>) -> Vec<usize> {
    let ok: Vec<usize> =
        (0..graph.nodes.len()).filter(|&i| filter.is_none_or(|q| matches_query(&graph.nodes[i], q))).collect();
    let mut out: Vec<usize> = ok.iter().copied().filter(|&i| graph.nodes[i].kind != Kind::Skill).collect();
    let skills: Vec<usize> = ok.iter().copied().filter(|&i| graph.nodes[i].kind == Kind::Skill).collect();
    if skills.len() <= MAX_DRAWN.saturating_sub(out.len()) {
        out.extend(skills);
    } else {
        let mut by_cat: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for i in skills {
            by_cat.entry(graph.nodes[i].category.clone()).or_default().push(i);
        }
        let mut cats: Vec<(String, Vec<usize>)> = by_cat.into_iter().collect();
        let mut round = 0usize;
        while out.len() < MAX_DRAWN {
            let mut added = false;
            for (_, v) in cats.iter_mut() {
                if out.len() >= MAX_DRAWN {
                    break;
                }
                if round < v.len() {
                    out.push(v[round]);
                    added = true;
                }
            }
            if !added {
                break;
            }
            round += 1;
        }
    }
    out
}

/// Render one `/starmap` invocation for `home`.
pub fn render(home: &Path, view: View, query: Option<&str>) -> Result<String, String> {
    let graph = build(home);
    let agents = graph.count(Kind::Agent);
    let skills = graph.count(Kind::Skill);
    let memory = graph.count(Kind::Memory);
    let links = graph.edges.len();
    let mut out = vec![format!("starmap · {agents} agents · {skills} skills · {memory} memory notes · {links} links")];
    if graph.skills_omitted > 0 {
        out.push(format!("{} skill files not scanned (cap {MAX_SKILL_FILES})", graph.skills_omitted));
    }
    if agents + skills + memory == 0 {
        out.push("nothing found under ~/.lobotomy or ~/.agents/skills".to_string());
        return Ok(out.join("\n"));
    }
    let visible: Vec<usize> =
        (0..graph.nodes.len()).filter(|&i| query.is_none_or(|q| matches_query(&graph.nodes[i], q))).collect();
    if let Some(q) = query {
        out.push(format!("filter \"{q}\" · {} matching node(s)", visible.len()));
        if visible.is_empty() {
            return Ok(out.join("\n"));
        }
    }

    match view {
        View::All => {
            let drawn = pick_drawn(&graph, query);
            let pos = layout(&graph, &drawn);
            out.push(String::new());
            out.extend(draw_map(&graph, &drawn, &pos));
            out.push(String::new());
            if drawn.len() < visible.len() {
                out.push(format!("{} nodes on map ({} more not drawn)", drawn.len(), visible.len() - drawn.len()));
            } else {
                out.push(format!("{} nodes on map", drawn.len()));
            }
            out.push("legend · A agent · * skill · m memory · . link".to_string());
            let mut clusters: BTreeMap<String, usize> = BTreeMap::new();
            for &i in &visible {
                let n = &graph.nodes[i];
                if n.kind == Kind::Skill {
                    *clusters.entry(n.category.clone()).or_default() += 1;
                }
            }
            let mut cats: Vec<(String, usize)> = clusters.into_iter().collect();
            cats.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            if !cats.is_empty() {
                let top: Vec<String> = cats.iter().take(12).map(|(c, n)| format!("{c} ({n})")).collect();
                out.push(format!("clusters · {}", top.join(" · ")));
            }
        }
        View::Agents => {
            for &i in &visible {
                let n = &graph.nodes[i];
                if n.kind != Kind::Agent {
                    continue;
                }
                let owned_skills = graph.edges.iter().filter(|e| e.kind == EdgeKind::AgentSkill && e.from == i).count();
                let owned_mem = graph.edges.iter().filter(|e| e.kind == EdgeKind::AgentMemory && e.from == i).count();
                let mut line = format!("agent {} · {owned_skills} skills · {owned_mem} memory", n.label);
                if !n.detail.is_empty() {
                    line.push_str(" · ");
                    line.push_str(&n.detail);
                }
                out.push(line);
            }
        }
        View::Skills => {
            let mut by_cat: BTreeMap<String, Vec<&Node>> = BTreeMap::new();
            for &i in &visible {
                let n = &graph.nodes[i];
                if n.kind == Kind::Skill {
                    by_cat.entry(n.category.clone()).or_default().push(n);
                }
            }
            for (cat, nodes) in &by_cat {
                out.push(format!("category {cat} · {} skill(s)", nodes.len()));
                let show = if query.is_some() { nodes.len() } else { nodes.len().min(8) };
                for n in nodes.iter().take(show) {
                    if n.detail.is_empty() {
                        out.push(format!("  skill {}", n.label));
                    } else {
                        out.push(format!("  skill {} · {}", n.label, n.detail));
                    }
                }
                if show < nodes.len() {
                    out.push(format!("  … {} more in {cat}", nodes.len() - show));
                }
            }
        }
        View::Memory => {
            for &i in &visible {
                let n = &graph.nodes[i];
                if n.kind != Kind::Memory {
                    continue;
                }
                out.push(format!("memory {} · {} · {}", n.category, n.label, n.detail));
            }
        }
        View::Links => {
            let mut lines = Vec::new();
            for e in &graph.edges {
                let a = &graph.nodes[e.from];
                let b = &graph.nodes[e.to];
                if let Some(q) = query
                    && !matches_query(a, q)
                    && !matches_query(b, q)
                {
                    continue;
                }
                lines.push(format!("{} {} ─ {}", e.kind.tag(), a.label, b.label));
            }
            lines.sort();
            lines.dedup();
            if lines.len() > 200 {
                let extra = lines.len() - 200;
                lines.truncate(200);
                lines.push(format!("… {extra} more link(s)"));
            }
            out.extend(lines);
        }
    }
    Ok(out.join("\n"))
}
