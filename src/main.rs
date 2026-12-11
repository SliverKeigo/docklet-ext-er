//! Docklet optional ER Diagram extension (`docklet-ext-er`).
//! Reads a Docklet tool-extension JSON request from stdin, runs deterministic
//! zero-overlap Sugiyama layout + orthogonal routing, and writes a structured
//! extension response (interactive graph + Markdown doc + Mermaid + SVG exports)
//! to stdout.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const CARD_HEADER_H: f64 = 34.0;
const CARD_ROW_H: f64 = 23.0;
const CARD_FOOTER_H: f64 = 22.0;
const CARD_PAD_Y: f64 = 4.0;
const LAYER_GAP_LR: f64 = 128.0;
const NODE_GAP_Y_LR: f64 = 28.0;
const LAYER_GAP_TB: f64 = 104.0;
const NODE_GAP_X_TB: f64 = 36.0;
const CLUSTER_GAP: f64 = 84.0;
const CANVAS_PAD: f64 = 48.0;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    command: String,
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    table: Option<String>,
    #[serde(default)]
    options: BTreeMap<String, Value>,
    #[serde(default)]
    data: RequestData,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestData {
    #[serde(default)]
    tables: Vec<TableInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TableInput {
    #[serde(default)]
    schema: String,
    name: String,
    #[serde(default)]
    columns: Vec<ColumnInput>,
    #[serde(default)]
    details: Option<TableDetailsInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ColumnInput {
    name: String,
    #[serde(default)]
    data_type: String,
    #[serde(default = "default_true")]
    nullable: bool,
    #[serde(default)]
    primary_key: bool,
    #[serde(default)]
    default_value: Option<String>,
    #[serde(default)]
    comment: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TableDetailsInput {
    #[serde(default)]
    constraints: Vec<ConstraintInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConstraintInput {
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    references: Option<FkRefInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FkRefInput {
    #[serde(default)]
    schema: String,
    table: String,
    #[serde(default)]
    columns: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GraphColumnRow {
    name: String,
    data_type: String,
    primary_key: bool,
    foreign_key: bool,
    nullable: bool,
}

#[derive(Debug, Clone, Copy, Serialize)]
struct Point {
    x: f64,
    y: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GraphNode {
    key: String,
    schema: String,
    name: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    isolated: bool,
    rows: Vec<GraphColumnRow>,
    hidden_count: usize,
    #[serde(skip)]
    layer: i32,
    #[serde(skip)]
    cluster: i32,
    #[serde(skip)]
    row_offsets: HashMap<String, f64>,
}

#[derive(Debug, Clone)]
struct EdgeInput {
    id: String,
    constraint_name: String,
    parent_table: String,
    parent_column: String,
    child_table: String,
    child_column: String,
    one_to_one: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GraphEdge {
    id: String,
    parent_key: String,
    parent_column: String,
    child_key: String,
    child_column: String,
    one_to_one: bool,
    self_loop: bool,
    points: Vec<Point>,
    parent_dir: Point,
    child_dir: Point,
    label_pos: Point,
    label: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GraphPayload {
    width: f64,
    height: f64,
    direction: String,
    nodes: Vec<GraphNode>,
    edges: Vec<GraphEdge>,
    isolated_total: usize,
    related_total: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Lr,
    Tb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColumnMode {
    Keys,
    Compact,
    All,
}

fn upper(s: &str) -> String {
    s.to_uppercase()
}

fn extract_edges(tables: &[TableInput]) -> Vec<EdgeInput> {
    let by_key: HashMap<String, &TableInput> = tables.iter().map(|t| (upper(&t.name), t)).collect();
    let mut edges = Vec::new();
    let mut seen = HashSet::new();

    for child in tables {
        let child_key = upper(&child.name);
        let pk_cols: HashSet<String> = child
            .columns
            .iter()
            .filter(|c| c.primary_key)
            .map(|c| upper(&c.name))
            .collect();
        let single_pk = pk_cols.len() == 1;
        let constraints = child
            .details
            .as_ref()
            .map(|d| d.constraints.as_slice())
            .unwrap_or(&[]);
        let unique_single: HashSet<String> = constraints
            .iter()
            .filter(|c| c.kind == "unique" && c.columns.len() == 1)
            .map(|c| upper(&c.columns[0]))
            .collect();

        for c in constraints {
            if c.kind != "foreignKey" {
                continue;
            }
            let Some(ref target) = c.references else { continue };
            let parent_key = upper(&target.table);
            let Some(parent_table) = by_key.get(&parent_key) else { continue };
            if !target.schema.is_empty()
                && !parent_table.schema.is_empty()
                && upper(&target.schema) != upper(&parent_table.schema)
            {
                continue;
            }
            let count = c.columns.len().min(target.columns.len());
            for i in 0..count {
                let child_col = &c.columns[i];
                let parent_col = &target.columns[i];
                let sig = format!("{parent_key}.{}->{child_key}.{}", upper(parent_col), upper(child_col));
                if !seen.insert(sig.clone()) {
                    continue;
                }
                let child_col_u = upper(child_col);
                let one_to_one = (single_pk && pk_cols.contains(&child_col_u)) || unique_single.contains(&child_col_u);
                edges.push(EdgeInput {
                    id: format!("{}#{i}", if c.name.is_empty() { &sig } else { &c.name }),
                    constraint_name: c.name.clone(),
                    parent_table: parent_key.clone(),
                    parent_column: parent_col.clone(),
                    child_table: child_key.clone(),
                    child_column: child_col.clone(),
                    one_to_one,
                });
            }
        }
    }
    edges
}

fn filter_by_focus(
    tables: &[TableInput],
    edges: &[EdgeInput],
    focus_table: &str,
    hops: usize,
) -> (Vec<TableInput>, Vec<EdgeInput>) {
    let focus_key = upper(focus_table);
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for e in edges {
        adj.entry(e.parent_table.clone()).or_default().push(e.child_table.clone());
        adj.entry(e.child_table.clone()).or_default().push(e.parent_table.clone());
    }
    let mut kept = HashSet::new();
    kept.insert(focus_key.clone());
    let mut frontier = vec![focus_key];
    for _ in 0..hops {
        let mut next = Vec::new();
        for k in &frontier {
            if let Some(nbs) = adj.get(k) {
                for nb in nbs {
                    if kept.insert(nb.clone()) {
                        next.push(nb.clone());
                    }
                }
            }
        }
        frontier = next;
    }
    let kept_tables = tables.iter().filter(|t| kept.contains(&upper(&t.name))).cloned().collect();
    let kept_edges = edges
        .iter()
        .filter(|e| kept.contains(&e.parent_table) && kept.contains(&e.child_table))
        .cloned()
        .collect();
    (kept_tables, kept_edges)
}

fn card_metrics(
    table: &TableInput,
    fk_cols: &HashSet<String>,
    mode: ColumnMode,
) -> (Vec<GraphColumnRow>, usize, f64, f64, HashMap<String, f64>) {
    let (mut pks, mut fks, mut rest) = (Vec::new(), Vec::new(), Vec::new());
    for c in &table.columns {
        let row = GraphColumnRow {
            name: c.name.clone(),
            data_type: c.data_type.clone(),
            primary_key: c.primary_key,
            foreign_key: fk_cols.contains(&upper(&c.name)),
            nullable: c.nullable,
        };
        if row.primary_key {
            pks.push(row);
        } else if row.foreign_key {
            fks.push(row);
        } else {
            rest.push(row);
        }
    }
    let total = pks.len() + fks.len() + rest.len();
    let shown: Vec<GraphColumnRow> = match mode {
        ColumnMode::All => pks.into_iter().chain(fks).chain(rest).collect(),
        ColumnMode::Keys => {
            let keys: Vec<_> = pks.into_iter().chain(fks).collect();
            if keys.is_empty() {
                rest.into_iter().take(3).collect()
            } else {
                keys
            }
        }
        ColumnMode::Compact => {
            let keys: Vec<_> = pks.into_iter().chain(fks).collect();
            let extra_n = 8usize.saturating_sub(keys.len()).max(2);
            keys.into_iter().chain(rest.into_iter().take(extra_n)).collect()
        }
    };
    let hidden = total.saturating_sub(shown.len());

    let mut max_chars = table.name.chars().count() + 6;
    let mut row_offsets = HashMap::new();
    let mut y = CARD_HEADER_H + CARD_PAD_Y;
    for r in &shown {
        let badge = if r.primary_key { 3 } else { 0 } + if r.foreign_key { 3 } else { 0 };
        max_chars = max_chars.max(r.name.chars().count() + r.data_type.chars().count().min(18) + badge + 4);
        row_offsets.insert(upper(&r.name), y + CARD_ROW_H / 2.0);
        y += CARD_ROW_H;
    }
    if hidden > 0 {
        y += CARD_FOOTER_H;
    }
    let width = ((max_chars as f64) * 7.2 + 32.0).clamp(205.0, 310.0).round();
    let height = (y + CARD_PAD_Y).max(CARD_HEADER_H + CARD_ROW_H);
    (shown, hidden, width, height, row_offsets)
}

fn connected_components(keys: &[String], edges: &[EdgeInput]) -> Vec<Vec<String>> {
    let mut adj: HashMap<&str, Vec<&str>> = keys.iter().map(|k| (k.as_str(), Vec::new())).collect();
    for e in edges {
        if e.parent_table == e.child_table {
            continue;
        }
        if let Some(v) = adj.get_mut(e.parent_table.as_str()) {
            v.push(&e.child_table);
        }
        if let Some(v) = adj.get_mut(e.child_table.as_str()) {
            v.push(&e.parent_table);
        }
    }
    let mut visited = HashSet::new();
    let mut comps = Vec::new();
    for k in keys {
        if !visited.insert(k.as_str()) {
            continue;
        }
        let mut q = VecDeque::from([k.as_str()]);
        let mut comp = Vec::new();
        while let Some(u) = q.pop_front() {
            comp.push(u.to_owned());
            if let Some(nbs) = adj.get(u) {
                for &nb in nbs {
                    if visited.insert(nb) {
                        q.push_back(nb);
                    }
                }
            }
        }
        comps.push(comp);
    }
    comps
}

fn assign_layers(comp: &[String], edges: &[EdgeInput]) -> HashMap<String, usize> {
    let set: HashSet<&str> = comp.iter().map(String::as_str).collect();
    let mut outgoing: HashMap<&str, BTreeSet<&str>> = comp.iter().map(|k| (k.as_str(), BTreeSet::new())).collect();
    let mut in_count: HashMap<&str, usize> = comp.iter().map(|k| (k.as_str(), 0)).collect();
    for e in edges {
        if e.parent_table == e.child_table
            || !set.contains(e.parent_table.as_str())
            || !set.contains(e.child_table.as_str())
        {
            continue;
        }
        if outgoing.get_mut(e.parent_table.as_str()).unwrap().insert(&e.child_table) {
            *in_count.get_mut(e.child_table.as_str()).unwrap() += 1;
        }
    }

    let mut state: HashMap<&str, u8> = comp.iter().map(|k| (k.as_str(), 0)).collect();
    let mut dag_out: HashMap<&str, Vec<&str>> = comp.iter().map(|k| (k.as_str(), Vec::new())).collect();
    let mut dag_in: HashMap<&str, usize> = comp.iter().map(|k| (k.as_str(), 0)).collect();
    let mut roots_first: Vec<&str> = comp.iter().map(String::as_str).collect();
    roots_first.sort_by(|a, b| in_count[a].cmp(&in_count[b]).then_with(|| a.cmp(b)));

    fn dfs<'a>(
        u: &'a str,
        outgoing: &HashMap<&'a str, BTreeSet<&'a str>>,
        state: &mut HashMap<&'a str, u8>,
        dag_out: &mut HashMap<&'a str, Vec<&'a str>>,
        dag_in: &mut HashMap<&'a str, usize>,
    ) {
        state.insert(u, 1);
        for &v in &outgoing[u] {
            let s = state[v];
            if s == 1 {
                continue;
            }
            dag_out.get_mut(u).unwrap().push(v);
            *dag_in.get_mut(v).unwrap() += 1;
            if s == 0 {
                dfs(v, outgoing, state, dag_out, dag_in);
            }
        }
        state.insert(u, 2);
    }

    for &k in &roots_first {
        if state[k] == 0 {
            dfs(k, &outgoing, &mut state, &mut dag_out, &mut dag_in);
        }
    }

    let mut indeg = dag_in.clone();
    let mut layer: HashMap<&str, usize> = comp.iter().map(|k| (k.as_str(), 0)).collect();
    let mut q: VecDeque<&str> = comp.iter().map(String::as_str).filter(|k| indeg[k] == 0).collect();
    q.make_contiguous().sort();
    while let Some(u) = q.pop_front() {
        let lu = layer[u];
        for &v in &dag_out[u] {
            if lu + 1 > layer[v] {
                layer.insert(v, lu + 1);
            }
            let next = indeg[v] - 1;
            indeg.insert(v, next);
            if next == 0 {
                q.push_back(v);
            }
        }
    }
    for &u in &roots_first {
        if dag_in[u] == 0 && !dag_out[u].is_empty() {
            if let Some(min_child) = dag_out[u].iter().map(|v| layer[v]).min() {
                if min_child > 1 {
                    layer.insert(u, min_child - 1);
                }
            }
        }
    }
    layer.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

fn order_layers(raw_layers: Vec<Vec<String>>, edges: &[EdgeInput]) -> Vec<Vec<String>> {
    let mut ordered: Vec<Vec<String>> = raw_layers
        .into_iter()
        .map(|mut l| {
            l.sort();
            l
        })
        .collect();
    let mut parents_of: HashMap<String, Vec<String>> = HashMap::new();
    let mut children_of: HashMap<String, Vec<String>> = HashMap::new();
    let mut pos: HashMap<String, usize> = HashMap::new();
    for l in &ordered {
        for (i, k) in l.iter().enumerate() {
            parents_of.insert(k.clone(), Vec::new());
            children_of.insert(k.clone(), Vec::new());
            pos.insert(k.clone(), i);
        }
    }
    for e in edges {
        if e.parent_table == e.child_table {
            continue;
        }
        if let Some(v) = parents_of.get_mut(&e.child_table) {
            v.push(e.parent_table.clone());
        }
        if let Some(v) = children_of.get_mut(&e.parent_table) {
            v.push(e.child_table.clone());
        }
    }
    let sweep = |layer: &mut Vec<String>, neighbors: &HashMap<String, Vec<String>>, pos: &mut HashMap<String, usize>| {
        let mut score: HashMap<String, f64> = HashMap::with_capacity(layer.len());
        for (i, k) in layer.iter().enumerate() {
            let nbs = &neighbors[k];
            let (mut sum, mut cnt) = (0.0, 0usize);
            for nb in nbs {
                if let Some(&p) = pos.get(nb) {
                    sum += p as f64;
                    cnt += 1;
                }
            }
            score.insert(k.clone(), if cnt > 0 { sum / cnt as f64 } else { i as f64 });
        }
        layer.sort_by(|a, b| score[a].total_cmp(&score[b]).then_with(|| a.cmp(b)));
        for (i, k) in layer.iter().enumerate() {
            pos.insert(k.clone(), i);
        }
    };

    for _ in 0..6 {
        for i in 1..ordered.len() {
            sweep(&mut ordered[i], &parents_of, &mut pos);
        }
        for i in (0..ordered.len().saturating_sub(1)).rev() {
            sweep(&mut ordered[i], &children_of, &mut pos);
        }
    }
    ordered
}

fn port_y(node: &GraphNode, col: &str) -> f64 {
    node.y + node.row_offsets.get(&upper(col)).copied().unwrap_or(CARD_HEADER_H / 2.0)
}

fn route_edges(edges: &[EdgeInput], nodes: &[GraphNode], direction: Direction) -> Vec<GraphEdge> {
    let by_key: HashMap<&str, &GraphNode> = nodes.iter().map(|n| (n.key.as_str(), n)).collect();
    let mut slots: HashMap<String, usize> = HashMap::new();
    let mut next_slot = |key: String| {
        let n = slots.get(&key).copied().unwrap_or(0);
        slots.insert(key, n + 1);
        n
    };
    let mut cluster_bounds: HashMap<i32, (f64, f64, f64, f64)> = HashMap::new();
    for n in nodes {
        if n.cluster < 0 {
            continue;
        }
        let b = cluster_bounds
            .entry(n.cluster)
            .or_insert((f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY));
        b.0 = b.0.min(n.y);
        b.1 = b.1.max(n.y + n.height);
        b.2 = b.2.min(n.x);
        b.3 = b.3.max(n.x + n.width);
    }

    let mut out = Vec::with_capacity(edges.len());
    for e in edges {
        let (Some(&parent), Some(&child)) = (by_key.get(e.parent_table.as_str()), by_key.get(e.child_table.as_str())) else {
            continue;
        };
        let label = format!("{} → {}", e.child_column, e.parent_column);
        if parent.key == child.key {
            let py = port_y(parent, &e.parent_column);
            let cy = port_y(child, &e.child_column);
            let y2 = if (cy - py).abs() < 12.0 { py + 18.0 } else { cy };
            let loop_x = parent.x + parent.width + 32.0 + (next_slot(format!("self:{}", parent.key)) as f64) * 14.0;
            out.push(GraphEdge {
                id: e.id.clone(),
                parent_key: parent.key.clone(),
                parent_column: e.parent_column.clone(),
                child_key: child.key.clone(),
                child_column: e.child_column.clone(),
                one_to_one: e.one_to_one,
                self_loop: true,
                points: vec![
                    Point { x: parent.x + parent.width, y: py },
                    Point { x: loop_x, y: py },
                    Point { x: loop_x, y: y2 },
                    Point { x: child.x + child.width, y: y2 },
                ],
                parent_dir: Point { x: 1.0, y: 0.0 },
                child_dir: Point { x: 1.0, y: 0.0 },
                label_pos: Point { x: loop_x + 6.0, y: (py + y2) / 2.0 },
                label,
            });
        } else if direction == Direction::Lr {
            let forward = child.x >= parent.x + parent.width - 10.0;
            let py = port_y(parent, &e.parent_column);
            let cy = port_y(child, &e.child_column);
            if forward && (child.layer - parent.layer).abs() <= 1 {
                let gl = parent.x + parent.width + 24.0;
                let gr = child.x - 24.0;
                let slot = next_slot(format!("lr:{}:{}->{}", parent.cluster, parent.layer, child.layer));
                let mid = if gr > gl + 16.0 {
                    gr.min(gl + ((slot % 6) as f64) * 14.0)
                } else {
                    (parent.x + parent.width + child.x) / 2.0
                };
                out.push(GraphEdge {
                    id: e.id.clone(),
                    parent_key: parent.key.clone(),
                    parent_column: e.parent_column.clone(),
                    child_key: child.key.clone(),
                    child_column: e.child_column.clone(),
                    one_to_one: e.one_to_one,
                    self_loop: false,
                    points: vec![
                        Point { x: parent.x + parent.width, y: py },
                        Point { x: mid, y: py },
                        Point { x: mid, y: cy },
                        Point { x: child.x, y: cy },
                    ],
                    parent_dir: Point { x: 1.0, y: 0.0 },
                    child_dir: Point { x: -1.0, y: 0.0 },
                    label_pos: Point { x: mid, y: (py + cy) / 2.0 },
                    label,
                });
            } else {
                let (min_y, max_y, _, _) = cluster_bounds
                    .get(&parent.cluster)
                    .copied()
                    .unwrap_or((parent.y.min(child.y), (parent.y + parent.height).max(child.y + child.height), 0.0, 0.0));
                let use_top = py + cy < min_y + max_y;
                let slot = next_slot(format!("bypass:{}:{}", parent.cluster, if use_top { "t" } else { "b" }));
                let lane_off = 18.0 + ((slot % 4) as f64) * 10.0;
                let lane_y = if use_top { min_y - lane_off } else { max_y + lane_off };
                let stub = 20.0 + ((slot % 4) as f64) * 8.0;
                let start_x = if forward { parent.x + parent.width } else { parent.x };
                let end_x = if forward { child.x } else { child.x + child.width };
                let p_dx = if forward { 1.0 } else { -1.0 };
                let c_dx = if forward { -1.0 } else { 1.0 };
                out.push(GraphEdge {
                    id: e.id.clone(),
                    parent_key: parent.key.clone(),
                    parent_column: e.parent_column.clone(),
                    child_key: child.key.clone(),
                    child_column: e.child_column.clone(),
                    one_to_one: e.one_to_one,
                    self_loop: false,
                    points: vec![
                        Point { x: start_x, y: py },
                        Point { x: start_x + p_dx * stub, y: py },
                        Point { x: start_x + p_dx * stub, y: lane_y },
                        Point { x: end_x + c_dx * stub, y: lane_y },
                        Point { x: end_x + c_dx * stub, y: cy },
                        Point { x: end_x, y: cy },
                    ],
                    parent_dir: Point { x: p_dx, y: 0.0 },
                    child_dir: Point { x: c_dx, y: 0.0 },
                    label_pos: Point { x: (start_x + end_x) / 2.0, y: lane_y },
                    label,
                });
            }
        } else {
            let px = parent.x + parent.width / 2.0;
            let cx = child.x + child.width / 2.0;
            let forward = child.y >= parent.y + parent.height - 10.0;
            let slot = next_slot(format!("tb:{}:{}->{}", parent.cluster, parent.layer, child.layer));
            if forward && (child.layer - parent.layer).abs() <= 1 {
                let gt = parent.y + parent.height + 22.0;
                let gb = child.y - 22.0;
                let mid_y = if gb > gt + 14.0 {
                    gb.min(gt + ((slot % 5) as f64) * 12.0)
                } else {
                    (parent.y + parent.height + child.y) / 2.0
                };
                out.push(GraphEdge {
                    id: e.id.clone(),
                    parent_key: parent.key.clone(),
                    parent_column: e.parent_column.clone(),
                    child_key: child.key.clone(),
                    child_column: e.child_column.clone(),
                    one_to_one: e.one_to_one,
                    self_loop: false,
                    points: vec![
                        Point { x: px, y: parent.y + parent.height },
                        Point { x: px, y: mid_y },
                        Point { x: cx, y: mid_y },
                        Point { x: cx, y: child.y },
                    ],
                    parent_dir: Point { x: 0.0, y: 1.0 },
                    child_dir: Point { x: 0.0, y: -1.0 },
                    label_pos: Point { x: (px + cx) / 2.0, y: mid_y },
                    label,
                });
            } else {
                let (_, _, _, max_x) = cluster_bounds
                    .get(&parent.cluster)
                    .copied()
                    .unwrap_or((0.0, 0.0, parent.x.min(child.x), (parent.x + parent.width).max(child.x + child.width)));
                let lane_x = max_x + 28.0 + (next_slot(format!("tb-bypass:{}", parent.cluster)) as f64) * 14.0;
                let sy = parent.y + parent.height;
                let ey = child.y;
                out.push(GraphEdge {
                    id: e.id.clone(),
                    parent_key: parent.key.clone(),
                    parent_column: e.parent_column.clone(),
                    child_key: child.key.clone(),
                    child_column: e.child_column.clone(),
                    one_to_one: e.one_to_one,
                    self_loop: false,
                    points: vec![
                        Point { x: px, y: sy },
                        Point { x: px, y: sy + 18.0 },
                        Point { x: lane_x, y: sy + 18.0 },
                        Point { x: lane_x, y: ey - 18.0 },
                        Point { x: cx, y: ey - 18.0 },
                        Point { x: cx, y: ey },
                    ],
                    parent_dir: Point { x: 0.0, y: 1.0 },
                    child_dir: Point { x: 0.0, y: -1.0 },
                    label_pos: Point { x: lane_x, y: (sy + ey) / 2.0 },
                    label,
                });
            }
        }
    }
    out
}

fn compute_layout(
    all_tables: &[TableInput],
    direction: Direction,
    column_mode: ColumnMode,
    show_isolated: bool,
    focus_table: Option<&str>,
    focus_hops: Option<usize>,
) -> (GraphPayload, Vec<TableInput>, Vec<EdgeInput>) {
    let all_edges = extract_edges(all_tables);
    let (scoped_tables, scoped_edges) = match (focus_table, focus_hops) {
        (Some(ft), Some(hops)) if !ft.is_empty() && hops > 0 => filter_by_focus(all_tables, &all_edges, ft, hops),
        _ => (all_tables.to_vec(), all_edges),
    };

    let mut fk_by_table: HashMap<String, HashSet<String>> = HashMap::new();
    let mut self_loops = HashSet::new();
    for e in &scoped_edges {
        if e.parent_table == e.child_table {
            self_loops.insert(e.parent_table.clone());
        }
        fk_by_table
            .entry(e.child_table.clone())
            .or_default()
            .insert(upper(&e.child_column));
    }

    let table_by_key: HashMap<String, &TableInput> = scoped_tables.iter().map(|t| (upper(&t.name), t)).collect();
    let mut metrics_by_key = HashMap::new();
    let empty_set = HashSet::new();
    for t in &scoped_tables {
        let k = upper(&t.name);
        let fks = fk_by_table.get(&k).unwrap_or(&empty_set);
        metrics_by_key.insert(k, card_metrics(t, fks, column_mode));
    }

    let mut keys: Vec<String> = table_by_key.keys().cloned().collect();
    keys.sort();
    let comps = connected_components(&keys, &scoped_edges);
    let (mut related_comps, mut isolated_keys) = (Vec::new(), Vec::new());
    for c in comps {
        if c.len() > 1 || self_loops.contains(&c[0]) {
            related_comps.push(c);
        } else {
            isolated_keys.push(c[0].clone());
        }
    }
    related_comps.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a[0].cmp(&b[0])));
    isolated_keys.sort();

    let related_total: usize = related_comps.iter().map(Vec::len).sum();
    let isolated_total = isolated_keys.len();
    let include_isolated = show_isolated || related_comps.is_empty();

    let mut nodes: Vec<GraphNode> = Vec::new();
    let make_node = |k: &str, x: f64, y: f64, layer: i32, cluster: i32, isolated: bool| -> GraphNode {
        let t = table_by_key[k];
        let (rows, hidden_count, width, height, row_offsets) = &metrics_by_key[k];
        GraphNode {
            key: k.to_owned(),
            schema: t.schema.clone(),
            name: t.name.clone(),
            x: x.round(),
            y: y.round(),
            width: *width,
            height: *height,
            isolated,
            rows: rows.clone(),
            hidden_count: *hidden_count,
            layer,
            cluster,
            row_offsets: row_offsets.clone(),
        }
    };

    let mut cursor_y = CANVAS_PAD;
    for (cluster_idx, comp) in related_comps.iter().enumerate() {
        let layer_map = assign_layers(comp, &scoped_edges);
        let max_layer = layer_map.values().copied().max().unwrap_or(0);
        let mut raw_layers = vec![Vec::new(); max_layer + 1];
        for k in comp {
            raw_layers[layer_map[k]].push(k.clone());
        }
        let ordered = order_layers(raw_layers, &scoped_edges);

        if direction == Direction::Lr {
            let col_widths: Vec<f64> = ordered
                .iter()
                .map(|l| l.iter().map(|k| metrics_by_key[k].2).fold(210.0f64, f64::max))
                .collect();
            let col_heights: Vec<f64> = ordered
                .iter()
                .map(|l| {
                    l.iter().map(|k| metrics_by_key[k].3).sum::<f64>()
                        + (l.len().saturating_sub(1) as f64) * NODE_GAP_Y_LR
                })
                .collect();
            let cluster_h = col_heights.iter().copied().fold(100.0f64, f64::max);
            let mut x = CANVAS_PAD;
            for (layer_idx, layer_keys) in ordered.iter().enumerate() {
                let mut y = cursor_y + ((cluster_h - col_heights[layer_idx]) / 2.0).round();
                for k in layer_keys {
                    nodes.push(make_node(k, x, y, layer_idx as i32, cluster_idx as i32, false));
                    y += metrics_by_key[k].3 + NODE_GAP_Y_LR;
                }
                x += col_widths[layer_idx] + LAYER_GAP_LR;
            }
            cursor_y += cluster_h + CLUSTER_GAP;
        } else {
            let row_heights: Vec<f64> = ordered
                .iter()
                .map(|l| l.iter().map(|k| metrics_by_key[k].3).fold(80.0f64, f64::max))
                .collect();
            let row_widths: Vec<f64> = ordered
                .iter()
                .map(|l| {
                    l.iter().map(|k| metrics_by_key[k].2).sum::<f64>()
                        + (l.len().saturating_sub(1) as f64) * NODE_GAP_X_TB
                })
                .collect();
            let cluster_w = row_widths.iter().copied().fold(240.0f64, f64::max);
            let mut y = cursor_y;
            for (layer_idx, layer_keys) in ordered.iter().enumerate() {
                let mut x = CANVAS_PAD + ((cluster_w - row_widths[layer_idx]) / 2.0).round();
                for k in layer_keys {
                    nodes.push(make_node(k, x, y, layer_idx as i32, cluster_idx as i32, false));
                    x += metrics_by_key[k].2 + NODE_GAP_X_TB;
                }
                y += row_heights[layer_idx] + LAYER_GAP_TB;
            }
            cursor_y = y - LAYER_GAP_TB + CLUSTER_GAP;
        }
    }

    if include_isolated && !isolated_keys.is_empty() {
        let cols_per_row = (isolated_keys.len() as f64).sqrt().ceil() as usize;
        let cols_per_row = cols_per_row.clamp(3, 6);
        let mut row_y = cursor_y;
        for chunk in isolated_keys.chunks(cols_per_row) {
            let mut x = CANVAS_PAD;
            let mut row_h = 0.0f64;
            for k in chunk {
                let (_, _, w, h, _) = metrics_by_key[k];
                nodes.push(make_node(k, x, row_y, -1, -1, true));
                row_h = row_h.max(h);
                x += w + 28.0;
            }
            row_y += row_h + 24.0;
        }
    }

    let present: HashSet<&str> = nodes.iter().map(|n| n.key.as_str()).collect();
    let active_edges: Vec<EdgeInput> = scoped_edges
        .iter()
        .filter(|e| present.contains(e.parent_table.as_str()) && present.contains(e.child_table.as_str()))
        .cloned()
        .collect();
    let mut routed = route_edges(&active_edges, &nodes, direction);

    let (mut min_x, mut min_y, mut max_r, mut max_b) = (f64::INFINITY, f64::INFINITY, CANVAS_PAD, CANVAS_PAD);
    for n in &nodes {
        min_x = min_x.min(n.x);
        min_y = min_y.min(n.y);
        max_r = max_r.max(n.x + n.width);
        max_b = max_b.max(n.y + n.height);
    }
    for e in &routed {
        for pt in &e.points {
            min_x = min_x.min(pt.x);
            min_y = min_y.min(pt.y);
            max_r = max_r.max(pt.x);
            max_b = max_b.max(pt.y);
        }
    }
    if !nodes.is_empty() && (min_x < CANVAS_PAD || min_y < CANVAS_PAD) {
        let dx = if min_x < CANVAS_PAD { (CANVAS_PAD - min_x).round() } else { 0.0 };
        let dy = if min_y < CANVAS_PAD { (CANVAS_PAD - min_y).round() } else { 0.0 };
        for n in &mut nodes {
            n.x += dx;
            n.y += dy;
        }
        for e in &mut routed {
            for pt in &mut e.points {
                pt.x += dx;
                pt.y += dy;
            }
            e.label_pos.x += dx;
            e.label_pos.y += dy;
        }
        max_r += dx;
        max_b += dy;
    }

    let payload = GraphPayload {
        width: (max_r + CANVAS_PAD).round().max(600.0),
        height: (max_b + CANVAS_PAD).round().max(400.0),
        direction: if direction == Direction::Lr { "LR".into() } else { "TB".into() },
        nodes,
        edges: routed,
        isolated_total,
        related_total,
    };
    (payload, scoped_tables, active_edges)
}

fn mermaid_id(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    if clean.is_empty() { "TABLE".into() } else { clean }
}

fn to_mermaid(tables: &[TableInput], edges: &[EdgeInput]) -> String {
    let mut id_by_key = HashMap::new();
    let mut lines = vec!["erDiagram".to_string()];
    for t in tables {
        let id = mermaid_id(&t.name);
        id_by_key.insert(upper(&t.name), id.clone());
        lines.push(format!("  {id} {{"));
        for c in &t.columns {
            let ty: String = c
                .data_type
                .split_whitespace()
                .collect::<Vec<_>>()
                .join("_")
                .replace(['(', ')', ','], "");
            let ty = if ty.is_empty() { "TEXT".to_string() } else { ty };
            let pk = if c.primary_key { " PK" } else { "" };
            lines.push(format!("    {ty} {}{pk}", mermaid_id(&c.name)));
        }
        lines.push("  }".into());
    }
    for e in edges {
        let p = id_by_key.get(&e.parent_table).cloned().unwrap_or_else(|| mermaid_id(&e.parent_table));
        let c = id_by_key.get(&e.child_table).cloned().unwrap_or_else(|| mermaid_id(&e.child_table));
        let rel = if e.one_to_one { "||--||" } else { "||--o{" };
        lines.push(format!("  {p} {rel} {c} : \"{} -> {}\"", e.child_column, e.parent_column));
    }
    lines.join("\n")
}

fn to_markdown(schema: &str, tables: &[TableInput], edges: &[EdgeInput]) -> String {
    let cell = |s: &str| s.replace('|', "\\|").replace(['\r', '\n'], " ").trim().to_string();
    let mut out = vec![
        format!("# {schema} ER 关系文档"),
        String::new(),
        format!("共 **{}** 张表，**{}** 条外键关联。", tables.len(), edges.len()),
        String::new(),
        "## ER 关系图（Mermaid）".into(),
        String::new(),
        "```mermaid".into(),
        to_mermaid(tables, edges),
        "```".into(),
        String::new(),
    ];
    if !edges.is_empty() {
        out.push("## 外键关联清单".into());
        out.push(String::new());
        out.push("| 子表 | 外键列 | 关系 | 父表 | 引用列 | 约束名 |".into());
        out.push("| --- | --- | --- | --- | --- | --- |".into());
        for e in edges {
            let cname = if e.constraint_name.is_empty() { "-".into() } else { cell(&e.constraint_name) };
            out.push(format!(
                "| `{}` | `{}` | {} | `{}` | `{}` | {} |",
                cell(&e.child_table),
                cell(&e.child_column),
                if e.one_to_one { "1 : 1" } else { "N : 1" },
                cell(&e.parent_table),
                cell(&e.parent_column),
                cname
            ));
        }
        out.push(String::new());
    }
    out.push("## 表结构明细".into());
    out.push(String::new());
    for t in tables {
        out.push(format!("### {}", t.name));
        out.push(String::new());
        out.push("| 列名 | 数据类型 | 主键 | 可空 | 默认值 | 注释 |".into());
        out.push("| --- | --- | --- | --- | --- | --- |".into());
        for c in &t.columns {
            let def = c.default_value.as_deref().map(cell).filter(|s| !s.is_empty()).unwrap_or_else(|| "-".into());
            let cmt = c.comment.as_deref().map(cell).filter(|s| !s.is_empty()).unwrap_or_else(|| "-".into());
            out.push(format!(
                "| `{}` | `{}` | {} | {} | {} | {} |",
                cell(&c.name),
                cell(&c.data_type),
                if c.primary_key { "PK" } else { "" },
                if c.nullable { "YES" } else { "NO" },
                def,
                cmt
            ));
        }
        out.push(String::new());
    }
    out.join("\n")
}

fn esc_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn svg_rounded_path(pts: &[Point], radius: f64) -> String {
    if pts.len() < 2 {
        return String::new();
    }
    let mut d = format!("M {} {}", pts[0].x, pts[0].y);
    for i in 1..pts.len() - 1 {
        let (prev, curr, next) = (pts[i - 1], pts[i], pts[i + 1]);
        let d1 = (curr.x - prev.x).hypot(curr.y - prev.y);
        let d2 = (next.x - curr.x).hypot(next.y - curr.y);
        let r = radius.min(d1 / 2.0).min(d2 / 2.0);
        if r < 1.0 {
            d.push_str(&format!(" L {} {}", curr.x, curr.y));
        } else {
            let x1 = curr.x - ((curr.x - prev.x) / d1) * r;
            let y1 = curr.y - ((curr.y - prev.y) / d1) * r;
            let x2 = curr.x + ((next.x - curr.x) / d2) * r;
            let y2 = curr.y + ((next.y - curr.y) / d2) * r;
            d.push_str(&format!(" L {x1:.1} {y1:.1} Q {} {} {x2:.1} {y2:.1}", curr.x, curr.y));
        }
    }
    let last = pts[pts.len() - 1];
    d.push_str(&format!(" L {} {}", last.x, last.y));
    d
}

fn to_svg(layout: &GraphPayload) -> String {
    let mut out = vec![
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}" viewBox="0 0 {} {}" font-family="system-ui, -apple-system, sans-serif">"#,
            layout.width, layout.height, layout.width, layout.height
        ),
        r##"  <rect width="100%" height="100%" fill="#f7f8fa" />"##.into(),
    ];
    for e in &layout.edges {
        out.push(format!(
            r##"  <path d="{}" fill="none" stroke="#8094b0" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" />"##,
            svg_rounded_path(&e.points, 8.0)
        ));
    }
    for n in &layout.nodes {
        out.push(format!(r#"  <g transform="translate({}, {})">"#, n.x, n.y));
        out.push(format!(
            r##"    <rect width="{}" height="{}" rx="8" fill="#ffffff" stroke="#d5dce6" stroke-width="1" />"##,
            n.width, n.height
        ));
        out.push(format!(
            r##"    <path d="M 0 8 Q 0 0 8 0 L {} 0 Q {} 0 {} 8 L {} {} L 0 {} Z" fill="#f0f4fa" />"##,
            n.width - 8.0, n.width, n.width, n.width, CARD_HEADER_H, CARD_HEADER_H
        ));
        out.push(format!(
            r##"    <line x1="0" y1="{CARD_HEADER_H}" x2="{}" y2="{CARD_HEADER_H}" stroke="#d5dce6" stroke-width="1" />"##,
            n.width
        ));
        out.push(format!(
            r##"    <text x="12" y="22" font-size="12.5" font-weight="600" fill="#18191c">{}</text>"##,
            esc_xml(&n.name)
        ));
        for (idx, row) in n.rows.iter().enumerate() {
            let ry = CARD_HEADER_H + CARD_PAD_Y + (idx as f64) * CARD_ROW_H + 15.0;
            if row.primary_key || row.foreign_key {
                let (tag, color) = if row.primary_key { ("PK", "#b4690e") } else { ("FK", "#0066dc") };
                out.push(format!(
                    r#"    <text x="10" y="{ry}" font-size="9.5" font-weight="700" font-family="Menlo, monospace" fill="{color}">{tag}</text>"#
                ));
            }
            out.push(format!(
                r##"    <text x="32" y="{ry}" font-size="11.5" fill="#18191c">{}</text>"##,
                esc_xml(&row.name)
            ));
            let dt: String = row.data_type.chars().take(18).collect();
            out.push(format!(
                r##"    <text x="{}" y="{ry}" text-anchor="end" font-size="10.5" font-family="Menlo, monospace" fill="#666b75">{}</text>"##,
                n.width - 10.0,
                esc_xml(&dt)
            ));
        }
        if n.hidden_count > 0 {
            let fy = CARD_HEADER_H + CARD_PAD_Y + (n.rows.len() as f64) * CARD_ROW_H + 14.0;
            out.push(format!(
                r##"    <text x="12" y="{fy}" font-size="10.5" fill="#666b75">+ {} 个其他列</text>"##,
                n.hidden_count
            ));
        }
        out.push("  </g>".into());
    }
    out.push("</svg>".into());
    out.join("\n")
}

fn handle(req: Request) -> Value {
    let schema = req.schema.clone().unwrap_or_else(|| "SCHEMA".into());
    let direction = match req.options.get("direction").and_then(Value::as_str) {
        Some("TB") => Direction::Tb,
        _ => Direction::Lr,
    };
    let column_mode = match req.options.get("columnMode").and_then(Value::as_str) {
        Some("keys") => ColumnMode::Keys,
        Some("all") => ColumnMode::All,
        _ => ColumnMode::Compact,
    };
    let show_isolated = req
        .options
        .get("showIsolated")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let focus_hops = if req.command == "table-er" {
        match req.options.get("focusHops").and_then(Value::as_str) {
            Some("all") => None,
            Some("2") => Some(2),
            _ => Some(1),
        }
    } else {
        None
    };

    let (graph, scoped_tables, active_edges) = compute_layout(
        &req.data.tables,
        direction,
        column_mode,
        show_isolated,
        req.table.as_deref(),
        focus_hops,
    );

    let svg = to_svg(&graph);
    let md = to_markdown(&schema, &scoped_tables, &active_edges);
    let mermaid = to_mermaid(&scoped_tables, &active_edges);
    let base = req
        .table
        .as_deref()
        .filter(|_| focus_hops.is_some())
        .unwrap_or(&schema);
    let subtitle = format!(
        "共 {} 张表（关联 {} · 孤立 {}）· {} 条外键",
        graph.nodes.len(),
        graph.related_total,
        graph.isolated_total,
        graph.edges.len()
    );

    serde_json::json!({
        "ok": true,
        "title": format!("{base} · ER 关系图"),
        "subtitle": subtitle,
        "views": [
            { "kind": "graph", "label": "ER 关系图", "graph": graph },
            { "kind": "markdown", "label": "Markdown 文档", "text": md },
            { "kind": "code", "label": "Mermaid 代码", "text": mermaid }
        ],
        "exports": [
            { "label": "导出 SVG 矢量图…", "fileName": format!("{base}-er.svg"), "ext": "svg", "content": svg },
            { "label": "导出 Markdown 文档…", "fileName": format!("{base}-er.md"), "ext": "md", "content": md },
            { "label": "导出 Mermaid 代码…", "fileName": format!("{base}-er.mmd"), "ext": "mmd", "content": mermaid }
        ]
    })
}

fn main() {
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        eprintln!("读取 stdin 失败：{e}");
        std::process::exit(1);
    }
    let req: Request = match serde_json::from_str(&input) {
        Ok(r) => r,
        Err(e) => {
            let err = serde_json::json!({ "ok": false, "error": format!("请求 JSON 无效：{e}"), "title": "ER 关系图", "views": [] });
            let _ = io::stdout().write_all(err.to_string().as_bytes());
            return;
        }
    };
    let out = handle(req);
    let _ = io::stdout().write_all(out.to_string().as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tables() -> Vec<TableInput> {
        vec![
            TableInput {
                schema: "HR".into(),
                name: "DEPARTMENTS".into(),
                columns: vec![
                    ColumnInput { name: "ID".into(), data_type: "NUMBER".into(), nullable: false, primary_key: true, default_value: None, comment: None },
                    ColumnInput { name: "NAME".into(), data_type: "VARCHAR2(50)".into(), nullable: false, primary_key: false, default_value: None, comment: Some("部门名称".into()) },
                ],
                details: Some(TableDetailsInput::default()),
            },
            TableInput {
                schema: "HR".into(),
                name: "EMPLOYEES".into(),
                columns: vec![
                    ColumnInput { name: "ID".into(), data_type: "NUMBER".into(), nullable: false, primary_key: true, default_value: None, comment: None },
                    ColumnInput { name: "DEPT_ID".into(), data_type: "NUMBER".into(), nullable: true, primary_key: false, default_value: None, comment: None },
                    ColumnInput { name: "MANAGER_ID".into(), data_type: "NUMBER".into(), nullable: true, primary_key: false, default_value: None, comment: None },
                ],
                details: Some(TableDetailsInput {
                    constraints: vec![
                        ConstraintInput {
                            name: "FK_EMP_DEPT".into(),
                            kind: "foreignKey".into(),
                            columns: vec!["DEPT_ID".into()],
                            references: Some(FkRefInput { schema: "HR".into(), table: "DEPARTMENTS".into(), columns: vec!["ID".into()] }),
                        },
                        ConstraintInput {
                            name: "FK_EMP_MGR".into(),
                            kind: "foreignKey".into(),
                            columns: vec!["MANAGER_ID".into()],
                            references: Some(FkRefInput { schema: "HR".into(), table: "EMPLOYEES".into(), columns: vec!["ID".into()] }),
                        },
                    ],
                }),
            },
            TableInput {
                schema: "HR".into(),
                name: "AUDIT_LOG".into(),
                columns: vec![
                    ColumnInput { name: "LOG_ID".into(), data_type: "NUMBER".into(), nullable: false, primary_key: true, default_value: None, comment: None },
                ],
                details: Some(TableDetailsInput::default()),
            },
        ]
    }

    #[test]
    fn layout_has_zero_overlap_handles_self_loop_and_exports_all_formats() {
        let tables = sample_tables();
        for dir in [Direction::Lr, Direction::Tb] {
            let (g, scoped, edges) = compute_layout(&tables, dir, ColumnMode::Compact, true, None, None);
            assert_eq!(g.nodes.len(), 3);
            assert_eq!(g.edges.len(), 2);
            assert_eq!(g.isolated_total, 1);
            assert_eq!(g.related_total, 2);
            assert!(g.width >= 600.0 && g.height >= 400.0);

            // Invariant: no two cards overlap
            for i in 0..g.nodes.len() {
                for j in (i + 1)..g.nodes.len() {
                    let (a, b) = (&g.nodes[i], &g.nodes[j]);
                    let overlap = a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y;
                    assert!(!overlap, "cards {} and {} overlapped", a.name, b.name);
                }
            }
            assert!(to_svg(&g).starts_with("<svg"));
            assert!(to_mermaid(&scoped, &edges).contains("DEPARTMENTS ||--o{ EMPLOYEES"));
            assert!(to_markdown("HR", &scoped, &edges).contains("# HR ER 关系文档"));
        }
    }

    #[test]
    fn cyclic_fk_graphs_terminate_with_zero_overlap() {
        let mk = |name: &str, target: &str| TableInput {
            schema: "S".into(),
            name: name.into(),
            columns: vec![
                ColumnInput { name: "ID".into(), data_type: "INT".into(), nullable: false, primary_key: true, default_value: None, comment: None },
                ColumnInput { name: "REF_ID".into(), data_type: "INT".into(), nullable: true, primary_key: false, default_value: None, comment: None },
            ],
            details: Some(TableDetailsInput {
                constraints: vec![ConstraintInput {
                    name: format!("FK_{name}_{target}"),
                    kind: "foreignKey".into(),
                    columns: vec!["REF_ID".into()],
                    references: Some(FkRefInput { schema: "S".into(), table: target.into(), columns: vec!["ID".into()] }),
                }],
            }),
        };
        let cycle = vec![mk("A", "B"), mk("B", "C"), mk("C", "A")];
        let (g, _, _) = compute_layout(&cycle, Direction::Lr, ColumnMode::Keys, true, None, None);
        assert_eq!(g.nodes.len(), 3);
        assert_eq!(g.edges.len(), 3);
        for i in 0..g.nodes.len() {
            for j in (i + 1)..g.nodes.len() {
                let (a, b) = (&g.nodes[i], &g.nodes[j]);
                let overlap = a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y;
                assert!(!overlap);
            }
        }
    }
}
