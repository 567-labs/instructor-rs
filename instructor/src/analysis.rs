//! Local preflight analysis and advisory output mode selection.
use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;

use crate::{InstructMacro, Mode, Provider};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SchemaFinding {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    pub path: String,
    pub suggestion: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SchemaAnalysis {
    pub findings: Vec<SchemaFinding>,
    pub total_fields: usize,
    pub max_depth: usize,
    pub has_recursion: bool,
    pub num_required: usize,
    pub num_optional: usize,
    pub estimated_token_overhead: usize,
}

/// Inspect the native schema of a response type prior to provider conversion.
pub fn analyze_schema<T: InstructMacro>() -> SchemaAnalysis {
    SchemaAnalysis::from_json_schema(&T::analysis_schema())
}

/// Suggest a mode using Python Instructor's strict-preference heuristic.
pub fn select_mode<T: InstructMacro>(provider: Provider) -> Mode {
    analyze_schema::<T>().select_mode(provider, true)
}

impl SchemaAnalysis {
    pub fn from_json_schema(schema: &Value) -> Self {
        let mut walk = Walk {
            report: Self::default(),
            root: schema,
            heights: HashMap::new(),
        };
        walk.report.max_depth = walk.depth(schema, "$");
        let mut report = walk.report;
        report.estimated_token_overhead = report.total_fields * 15;
        report.globals();
        report
    }

    pub fn has_errors(&self) -> bool {
        self.findings.iter().any(|f| f.severity == Severity::Error)
    }

    pub fn has_warnings(&self) -> bool {
        self.findings
            .iter()
            .any(|f| f.severity == Severity::Warning)
    }

    /// Structural heuristic in the range 0 through 100.
    pub fn complexity_score(&self) -> usize {
        self.total_fields.min(15) * 2
            + self.max_depth.min(4) * 8
            + usize::from(self.has_recursion) * 20
            + (self.estimated_token_overhead / 100).min(18)
    }

    /// Provider-independent hint when the schema is recursive, deep or complex.
    pub fn recommended_mode(&self) -> Option<Mode> {
        if self.has_recursion {
            Some(Mode::MarkdownJson)
        } else if self.complexity_score() > 70 || self.max_depth > 4 {
            Some(Mode::JsonSchema)
        } else {
            None
        }
    }

    /// Suggest a mode using a precomputed report. The candidate set follows
    /// the Python provider declarations. This is advisory and independent of
    /// modes that can be requested explicitly at a particular deployment.
    pub fn select_mode(&self, provider: Provider, prefer_strict: bool) -> Mode {
        use Mode::{Json, JsonSchema, MarkdownJson, Tools};
        match provider {
            Provider::Google | Provider::Anthropic if self.has_recursion => Json,
            _ if self.has_recursion => MarkdownJson,
            Provider::Google => Tools,
            _ if prefer_strict && self.recommended_mode().is_some() => JsonSchema,
            Provider::Anthropic if self.complexity_score() > 70 => JsonSchema,
            _ if self.complexity_score() > 70 => MarkdownJson,
            _ => Tools,
        }
    }

    fn finding(
        &mut self,
        severity: Severity,
        code: &'static str,
        message: String,
        path: &str,
        suggestion: &'static str,
    ) {
        self.findings.push(SchemaFinding {
            severity,
            code,
            message,
            path: path.to_string(),
            suggestion,
        });
    }

    fn globals(&mut self) {
        use Severity::{Error, Warning};
        let depth = self.max_depth;
        if depth > 4 {
            let (severity, code) = if depth > 7 {
                (Error, "DEPTH_EXCESSIVE")
            } else {
                (Warning, "DEPTH_HIGH")
            };
            self.finding(
                severity,
                code,
                format!("Schema depth is {depth}."),
                "",
                "Flatten nested structures or extract sub-models in separate calls.",
            );
        }
        let fields = self.total_fields;
        if fields > 20 {
            let (severity, code) = if fields > 50 {
                (Error, "TOO_MANY_FIELDS")
            } else {
                (Warning, "MANY_FIELDS")
            };
            self.finding(
                severity,
                code,
                format!("Schema has {fields} total fields."),
                "",
                "Review which fields are needed in a single extraction.",
            );
        }
        if self.num_required > 12 {
            self.finding(
                Warning,
                "MANY_REQUIRED",
                format!("Schema has {} required fields.", self.num_required),
                "",
                "Consider whether some fields are optional.",
            );
        }
    }
}

struct Walk<'a> {
    report: SchemaAnalysis,
    root: &'a Value,
    // An inline visit and a $ref can reach the same node in the borrowed tree.
    // None marks an active visit, Some(height) a completed one.
    heights: HashMap<*const Value, Option<usize>>,
}

impl<'a> Walk<'a> {
    fn depth(&mut self, node: &'a Value, path: &str) -> usize {
        self.visit(node, path, None)
    }

    fn visit(&mut self, node: &'a Value, path: &str, name: Option<&str>) -> usize {
        let id = std::ptr::from_ref(node);
        if let Some(height) = self.heights.get(&id) {
            if let Some(h) = height {
                return *h;
            }
            self.report.has_recursion = true;
            self.report.finding(
                Severity::Warning,
                "RECURSIVE_REF",
                format!("Recursive reference to {}.", name.unwrap_or(path)),
                path,
                "Check whether the selected deployment accepts recursive schemas.",
            );
            return 0;
        }
        self.heights.insert(id, None);
        let height = match name {
            Some(name) => self.node_height(node, &format!("{path}.${name}")),
            None => self.node_height(node, path),
        };
        self.heights.insert(id, Some(height));
        height
    }

    fn node_height(&mut self, node: &'a Value, path: &str) -> usize {
        if let Some(reference) = node["$ref"].as_str() {
            if let Some(target) = reference
                .strip_prefix('#')
                .and_then(|p| self.root.pointer(p))
            {
                let name = reference
                    .rsplit('/')
                    .next()
                    .unwrap()
                    .replace("~1", "/")
                    .replace("~0", "~");
                return self.visit(target, path, Some(&name));
            }
        }
        let mut height = 0;
        for key in ["anyOf", "oneOf", "allOf"] {
            if let Some(values) = node[key].as_array() {
                for (index, item) in values.iter().enumerate() {
                    height = height.max(self.depth(item, &format!("{path}.{key}[{index}]")));
                }
            }
        }
        if let Some(values) = node["enum"].as_array() {
            let count = values.len();
            if count > 15 {
                let (severity, code) = if count > 50 {
                    (Severity::Error, "ENUM_TOO_LARGE")
                } else {
                    (Severity::Warning, "ENUM_LARGE")
                };
                self.report.finding(
                    severity,
                    code,
                    format!("Enum at {path} has {count} values."),
                    path,
                    "Review the size of the enumerated choice set.",
                );
            }
        }
        if let Some(properties) = node["properties"].as_object() {
            let count = properties.len();
            self.report.total_fields += count;
            if count > 10 {
                self.report.finding(
                    Severity::Warning,
                    "WIDE_OBJECT",
                    format!("Object at {path} has {count} properties."),
                    path,
                    "Consider grouping related properties.",
                );
            }
            let required = node["required"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            // Index wide objects once. Tiny objects avoid the allocation.
            let names: Option<HashSet<_>> = (count > 10 && required.len() > 10)
                .then(|| required.iter().filter_map(Value::as_str).collect());
            for (key, item) in properties {
                let mandatory = match &names {
                    Some(names) => names.contains(key.as_str()),
                    None => required.iter().any(|s| s == key),
                };
                self.report.num_required += usize::from(mandatory);
                self.report.num_optional += usize::from(!mandatory);
                // No children or findings. Skip path allocation and memoization.
                if item.as_object().is_some_and(|o| {
                    o.keys().all(|k| {
                        matches!(
                            k.as_str(),
                            "type" | "title" | "description" | "format" | "default"
                        )
                    })
                }) {
                    height = height.max(1);
                } else {
                    height = height.max(1 + self.depth(item, &format!("{path}.{key}")));
                }
            }
        }
        if node["additionalProperties"].is_object() {
            height =
                height.max(1 + self.depth(&node["additionalProperties"], &format!("{path}.*")));
        }
        if let Some(items) = node.get("items") {
            height = height.max(1 + self.depth(items, &format!("{path}[]")));
        }
        if let Some(values) = node["prefixItems"].as_array() {
            for (index, item) in values.iter().enumerate() {
                height = height.max(1 + self.depth(item, &format!("{path}[{index}]")));
            }
        }
        height
    }
}
