//! The KPIs' results: printed as they come, written as JSON, and checked against their targets.

use std::path::Path;

/// What a result has to be.
#[derive(Debug, Clone, Copy)]
pub enum Target {
    AtMost(f64),
    AtLeast(f64),
    /// No target: the number is recorded.
    None,
}

/// One result of one KPI over one transport.
#[derive(Debug)]
pub struct Row {
    pub transport: &'static str,
    pub kpi: &'static str,
    pub measure: &'static str,
    pub value: f64,
    pub unit: &'static str,
    pub target: Target,
    /// Whether CI fails a build that misses it: only results the runner's speed can't move (ADR 0001).
    pub gated: bool,
    /// A gated miss already known, with the task that fixes it: reported, but not failing the check.
    pub known_miss: Option<&'static str>,
}

impl Row {
    pub fn new(
        transport: &'static str,
        kpi: &'static str,
        measure: &'static str,
        value: f64,
        unit: &'static str,
        target: Target,
    ) -> Self {
        Self {
            transport,
            kpi,
            measure,
            value,
            unit,
            target,
            gated: false,
            known_miss: None,
        }
    }

    /// Marks it as one CI gates on.
    pub fn gated(mut self) -> Self {
        self.gated = true;
        self
    }

    /// Marks a miss as known, fixed by `task`.
    #[allow(
        dead_code,
        reason = "ADR 0001's way to record a gated KPI's miss; none is recorded now"
    )]
    pub fn known_miss(mut self, task: &'static str) -> Self {
        self.known_miss = Some(task);
        self
    }

    pub fn is_met(&self) -> bool {
        match self.target {
            Target::AtMost(bound) => self.value <= bound,
            Target::AtLeast(bound) => self.value >= bound,
            Target::None => true,
        }
    }

    fn line(&self) -> String {
        let target = match self.target {
            Target::AtMost(bound) => format!("≤ {bound:.2}"),
            Target::AtLeast(bound) => format!("≥ {bound:.2}"),
            Target::None => String::new(),
        };
        let verdict = match (self.target, self.is_met()) {
            (Target::None, _) => "recorded",
            (_, true) => "ok",
            (_, false) => "MISSED",
        };
        let gate = match (self.gated, self.known_miss) {
            (false, _) => String::new(),
            (true, None) => " (gated)".into(),
            (true, Some(task)) => format!(" (gated; a known miss, {task})"),
        };
        format!(
            "{:<6} {:<16} {:<30} {:>12.1} {:<9} {:<12} {verdict}{gate}",
            self.transport, self.kpi, self.measure, self.value, self.unit, target,
        )
    }

    fn json(&self) -> serde_json::Value {
        let (bound, value) = match self.target {
            Target::AtMost(bound) => ("at_most", Some(bound)),
            Target::AtLeast(bound) => ("at_least", Some(bound)),
            Target::None => ("none", None),
        };
        serde_json::json!({
            "transport": self.transport,
            "kpi": self.kpi,
            "measure": self.measure,
            "value": self.value,
            "unit": self.unit,
            "target": { "bound": bound, "value": value },
            "gated": self.gated,
            "known_miss": self.known_miss,
            "met": self.is_met(),
        })
    }
}

/// Every result of a run.
#[derive(Debug, Default)]
pub struct Report {
    rows: Vec<Row>,
}

impl Report {
    /// Adds `row`, and prints it.
    pub fn add(&mut self, row: Row) {
        println!("{}", row.line());
        self.rows.push(row);
    }

    /// Writes every result to `path`, as JSON.
    pub fn write(&self, path: &Path) {
        let rows: Vec<_> = self.rows.iter().map(Row::json).collect();
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(path, serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
    }

    /// The gated results that missed their targets, known misses aside.
    pub fn missed_gates(&self) -> Vec<&Row> {
        self.rows
            .iter()
            .filter(|row| row.gated && row.known_miss.is_none() && !row.is_met())
            .collect()
    }
}
