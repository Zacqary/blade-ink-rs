impl ValidationContext {
    fn validate_nodes_vars(&self, nodes: &[Node], scope: &ScopeInfo) -> Result<(), CompilerError> {
        for node in nodes {
            self.validate_node_vars(node, scope)?;
        }
        Ok(())
    }

    fn validate_node_vars(&self, node: &Node, scope: &ScopeInfo) -> Result<(), CompilerError> {
        match node {
            Node::OutputExpression(expr) => self.validate_expr_vars(expr, scope)?,
            Node::Assignment { expression, .. } => self.validate_expr_vars(expression, scope)?,
            Node::ReturnExpr(expr) => self.validate_expr_vars(expr, scope)?,
            Node::Conditional {
                condition,
                when_true,
                when_false,
            } => {
                self.validate_condition_vars(condition, scope)?;
                self.validate_nodes_vars(when_true, scope)?;
                if let Some(wf) = when_false {
                    self.validate_nodes_vars(wf, scope)?;
                }
            }
            Node::SwitchConditional { value, branches } => {
                self.validate_expr_vars(value, scope)?;
                for (case, body) in branches {
                    if let Some(e) = case {
                        self.validate_expr_vars(e, scope)?;
                    }
                    self.validate_nodes_vars(body, scope)?;
                }
            }
            Node::Choice(c) => {
                for cond in &c.conditions {
                    self.validate_condition_vars(cond, scope)?;
                }
                self.validate_nodes_vars(&c.body, scope)?;
            }
            Node::Sequence(seq) => {
                for branch in &seq.branches {
                    self.validate_nodes_vars(branch, scope)?;
                }
            }
            Node::VoidCall { args, .. }
            | Node::TunnelDivert { args, .. }
            | Node::TunnelOnwardsWithTarget { args, .. } => {
                for a in args {
                    self.validate_expr_vars(a, scope)?;
                }
            }
            Node::Divert(divert) | Node::ThreadDivert(divert) => {
                for a in &divert.arguments {
                    self.validate_expr_vars(a, scope)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn validate_condition_vars(
        &self,
        cond: &Condition,
        scope: &ScopeInfo,
    ) -> Result<(), CompilerError> {
        if let Condition::Expression(expr) = cond {
            self.validate_expr_vars(expr, scope)?;
        }
        Ok(())
    }

    fn validate_expr_vars(
        &self,
        expr: &Expression,
        scope: &ScopeInfo,
    ) -> Result<(), CompilerError> {
        match expr {
            Expression::Variable(name) if scope.forbidden.contains(name.as_str()) => {
                return Err(CompilerError::invalid_source(format!(
                    "Unresolved variable: {name}"
                )));
            }
            Expression::Variable(name)
                if name.contains('.') && !self.resolves_dotted(name, scope) =>
            {
                return Err(CompilerError::invalid_source(format!(
                    "Could not find target for read count: {name}"
                )));
            }
            Expression::Variable(name)
                if !name.contains('.') && !self.resolves_bare(name, scope) =>
            {
                return Err(CompilerError::invalid_source(format!(
                    "Unresolved variable: {name}"
                )));
            }
            Expression::Variable(_) => {}
            Expression::Negate(e) | Expression::Not(e) => {
                self.validate_expr_vars(e, scope)?;
            }
            Expression::Binary { left, right, .. } => {
                self.validate_expr_vars(left, scope)?;
                self.validate_expr_vars(right, scope)?;
            }
            Expression::FunctionCall { args, .. } => {
                for a in args {
                    self.validate_expr_vars(a, scope)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// A bare name must name a variable, a list, a list item, an external
    /// function, or a read-count target reachable from this scope. Inklecate
    /// resolves the latter by walking the ancestry of the reference, so a knot
    /// can address its own stitches and any label they contain.
    fn resolves_bare(&self, name: &str, scope: &ScopeInfo) -> bool {
        scope.locals.contains(name)
            || self.global_var_names.contains(name)
            || self.const_names.contains(name)
            || self.flow_names.contains(name)
            || self.external_functions.contains(name)
            || self.list_names.contains(name)
            || self.bare_list_items.contains(name)
            || self.labels.contains(name)
            || scope.knot.as_deref().is_some_and(|knot| {
                self.valid_targets.contains(&format!("{knot}.{name}"))
                    || label_under_prefix(&self.labels, &format!("{knot}."), name)
            })
    }

    /// A dotted name must address a flow, a labelled weave point, or a
    /// qualified list item — either absolutely or relative to the enclosing knot.
    fn resolves_dotted(&self, name: &str, scope: &ScopeInfo) -> bool {
        self.valid_targets.contains(name)
            || self.qualified_list_items.contains(name)
            || scope
                .knot
                .as_deref()
                .is_some_and(|knot| self.valid_targets.contains(&format!("{knot}.{name}")))
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// True when any label under `prefix` (at any nesting depth) ends in `name`.
fn label_under_prefix(labels: &BTreeSet<String>, prefix: &str, name: &str) -> bool {
    let suffix = format!(".{name}");
    labels
        .iter()
        .any(|label| label.starts_with(prefix) && label.ends_with(&suffix))
}

struct ScopeInfo {
    /// Variables that are explicitly forbidden in this scope (e.g., parent knot's temps when inside a stitch)
    forbidden: BTreeSet<String>,
    /// Enclosing knot name, or `None` at root scope.
    knot: Option<String>,
    /// Parameters, divert parameters and temps visible in this scope.
    locals: BTreeSet<String>,
}

/// Collect all temp variable names defined via `~temp x = ...` or `~ temp x = ...`
/// (i.e. `Node::Assignment { mode: TempSet }`) within a flat list of nodes.
/// Does NOT descend into child flows.
fn collect_temps_from_nodes(nodes: &[Node]) -> BTreeSet<String> {
    let mut temps = BTreeSet::new();
    collect_temps_recursive(nodes, &mut temps);
    temps
}

fn collect_temps_recursive(nodes: &[Node], out: &mut BTreeSet<String>) {
    for node in nodes {
        match node {
            Node::Assignment {
                variable_name,
                mode: AssignMode::TempSet,
                ..
            } => {
                out.insert(variable_name.clone());
            }
            Node::Choice(c) => collect_temps_recursive(&c.body, out),
            Node::Conditional {
                when_true,
                when_false,
                ..
            } => {
                collect_temps_recursive(when_true, out);
                if let Some(wf) = when_false {
                    collect_temps_recursive(wf, out);
                }
            }
            Node::SwitchConditional { branches, .. } => {
                for (_, body) in branches {
                    collect_temps_recursive(body, out);
                }
            }
            Node::Sequence(seq) => {
                for branch in &seq.branches {
                    collect_temps_recursive(branch, out);
                }
            }
            _ => {}
        }
    }
}
