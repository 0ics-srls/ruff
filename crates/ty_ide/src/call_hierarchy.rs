use crate::Db;
use crate::find_references::find_references;
use crate::goto::find_goto_target;
use crate::symbols::{SymbolKind, symbols_for_file};
use ruff_db::files::File;
use ruff_db::parsed::parsed_module;
use ruff_python_ast::name::Name;
use ruff_text_size::{Ranged, TextRange, TextSize};
use rustc_hash::FxHashMap;
use ty_python_semantic::types::TypeDefinition;
use ty_python_semantic::{HasType, SemanticModel};

/// Represents a call hierarchy item returned by the LSP call hierarchy requests.
#[derive(Debug, Clone)]
pub struct CallHierarchyItem {
    /// The name of the function or method.
    pub name: Name,
    /// The fully-qualified name or detail string (e.g., `mymodule.function_name`).
    pub detail: Option<String>,
    /// The file containing the function definition.
    pub file: File,
    /// The range covering the full function definition.
    pub full_range: TextRange,
    /// The range of the function name (for selection/focus).
    pub selection_range: TextRange,
}

/// Prepare the call hierarchy at a given position.
///
/// Returns `None` if the position is not on a function or method definition/reference.
pub fn prepare_call_hierarchy(
    db: &dyn Db,
    file: File,
    offset: TextSize,
) -> Option<CallHierarchyItem> {
    let module = parsed_module(db, file).load(db);
    let model = SemanticModel::new(db, file);
    let goto_target = find_goto_target(&model, &module, offset)?;
    let ty = goto_target.inferred_type(&model)?;

    let definition = ty.definition(db)?;
    match &definition {
        TypeDefinition::Function(_) => {}
        _ => return None,
    }

    let full_range = definition.full_range(db)?;
    let focus_range = definition.focus_range(db)?;
    let def_file = full_range.file();

    let name = definition
        .definition()
        .and_then(|d| d.name(db))
        .map(|n| Name::new(&n))
        .unwrap_or_else(|| Name::new("<anonymous>"));

    let detail =
        ty_module_resolver::file_to_module(db, def_file).map(|m| m.name(db).to_string());

    Some(CallHierarchyItem {
        name,
        detail,
        file: def_file,
        full_range: full_range.range(),
        selection_range: focus_range.range(),
    })
}

/// Represents an outgoing call (a function called by the target function).
#[derive(Debug, Clone)]
pub struct OutgoingCall {
    /// The function that is called by the target.
    pub to: CallHierarchyItem,
    /// The ranges within the target function where this call occurs.
    pub from_ranges: Vec<TextRange>,
}

/// Find all outgoing calls (callees) from the function at the given position.
///
/// Walks the AST of the function body, finds all call expressions,
/// and resolves each to a function definition.
pub fn call_hierarchy_outgoing(
    db: &dyn Db,
    file: File,
    offset: TextSize,
) -> Vec<OutgoingCall> {
    // First, prepare to identify the target function and get its body range.
    let module = parsed_module(db, file).load(db);
    let model = SemanticModel::new(db, file);
    let Some(goto_target) = find_goto_target(&model, &module, offset) else {
        return vec![];
    };
    let Some(ty) = goto_target.inferred_type(&model) else {
        return vec![];
    };
    let Some(definition) = ty.definition(db) else {
        return vec![];
    };
    if !matches!(&definition, TypeDefinition::Function(_)) {
        return vec![];
    }
    let Some(full_range) = definition.full_range(db) else {
        return vec![];
    };
    let target_file = full_range.file();
    let target_range = full_range.range();

    // Now scan all symbols in the same file to find call-like references
    // within the target function's range. We use find_references on each
    // name expression inside the body, but that's too expensive.
    // Instead, use a simpler approach: scan references that the function makes.
    //
    // We walk the source text of the function and for each name that appears,
    // try to resolve it. But this is also expensive.
    //
    // Pragmatic approach: iterate over all symbols in the file, and for each
    // function/method symbol, check if any reference to it exists within
    // our target function's range. This leverages the existing references engine.
    //
    // Actually, the simplest approach: use the AST directly.
    // Walk the parsed AST of the target function body, collect ExprCall nodes,
    // resolve each callee via the semantic model.

    let target_model = SemanticModel::new(db, target_file);
    let target_module = parsed_module(db, target_file).load(db);

    // Collect all call expressions within the function range.
    let mut callees: FxHashMap<(File, TextSize), (CallHierarchyItem, Vec<TextRange>)> =
        FxHashMap::default();

    collect_calls_in_range(
        db,
        &target_model,
        &target_module,
        target_range,
        &mut callees,
    );

    callees
        .into_values()
        .map(|(to, from_ranges)| OutgoingCall { to, from_ranges })
        .collect()
}

/// Walk the AST to find call expressions within the given range,
/// resolve each to a function definition, and collect them.
fn collect_calls_in_range(
    db: &dyn Db,
    model: &SemanticModel,
    module: &ruff_db::parsed::ParsedModuleRef,
    range: TextRange,
    callees: &mut FxHashMap<(File, TextSize), (CallHierarchyItem, Vec<TextRange>)>,
) {
    use ruff_python_ast::visitor::source_order::{SourceOrderVisitor, TraversalSignal};
    use ruff_python_ast::AnyNodeRef;

    struct CallVisitor<'a, 'db> {
        db: &'a dyn Db,
        model: &'a SemanticModel<'db>,
        range: TextRange,
        callees: &'a mut FxHashMap<(File, TextSize), (CallHierarchyItem, Vec<TextRange>)>,
    }

    impl<'ast> SourceOrderVisitor<'ast> for CallVisitor<'_, '_> {
        fn enter_node(&mut self, node: AnyNodeRef<'ast>) -> TraversalSignal {
            // Skip nodes entirely outside our target range.
            // A node overlapping the range (e.g., a parent class containing
            // the target method) must still be traversed.
            if !self.range.intersect(node.range()).is_some_and(|r| !r.is_empty()) {
                return TraversalSignal::Skip;
            }

            if let AnyNodeRef::ExprCall(call) = node {
                let call_range = call.func.range();
                // Try to resolve the callee.
                if let Some(callee_ty) = (*call.func).inferred_type(self.model) {
                    if let Some(definition) = callee_ty.definition(self.db as &dyn Db) {
                        if matches!(&definition, TypeDefinition::Function(_)) {
                            if let Some(full_range) = definition.full_range(self.db) {
                                if let Some(focus_range) = definition.focus_range(self.db) {
                                    let def_file = full_range.file();
                                    let name = definition
                                        .definition()
                                        .and_then(|d| d.name(self.db))
                                        .map(|n| Name::new(&n))
                                        .unwrap_or_else(|| Name::new("<anonymous>"));
                                    let detail =
                                        ty_module_resolver::file_to_module(self.db, def_file)
                                            .map(|m| m.name(self.db).to_string());
                                    let key = (def_file, focus_range.range().start());
                                    self.callees
                                        .entry(key)
                                        .and_modify(|(_, ranges)| ranges.push(call_range))
                                        .or_insert_with(|| {
                                            (
                                                CallHierarchyItem {
                                                    name,
                                                    detail,
                                                    file: def_file,
                                                    full_range: full_range.range(),
                                                    selection_range: focus_range.range(),
                                                },
                                                vec![call_range],
                                            )
                                        });
                                }
                            }
                        }
                    }
                }
            }

            TraversalSignal::Traverse
        }
    }

    let mut visitor = CallVisitor {
        db,
        model,
        range,
        callees,
    };
    AnyNodeRef::from(module.syntax()).visit_source_order(&mut visitor);
}

/// Represents an incoming call (a caller of the target function).
#[derive(Debug, Clone)]
pub struct IncomingCall {
    /// The function that calls the target.
    pub from: CallHierarchyItem,
    /// The ranges within the caller where the target function is called.
    pub from_ranges: Vec<TextRange>,
}

/// Find all incoming calls (callers) for the function at the given position.
///
/// For each reference to the target function, finds the containing function
/// and groups references by caller.
pub fn call_hierarchy_incoming(
    db: &dyn Db,
    file: File,
    offset: TextSize,
) -> Vec<IncomingCall> {
    let Some(refs) = find_references(db, file, offset, false) else {
        return vec![];
    };

    // Group references by their containing function.
    // Key: (file, selection_range_start) uniquely identifies a function.
    let mut callers: FxHashMap<(File, TextSize), (CallHierarchyItem, Vec<TextRange>)> =
        FxHashMap::default();

    for reference in &refs {
        let ref_file = reference.file();
        let ref_range = reference.range();
        let symbols = symbols_for_file(db, ref_file);

        // Find the innermost function/method containing this reference.
        let mut best_container: Option<(Name, TextRange, TextRange)> = None;
        for (_id, symbol) in symbols.iter() {
            if !matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method) {
                continue;
            }
            if !symbol.full_range.contains_range(ref_range) {
                continue;
            }
            // Pick the innermost (smallest) containing function.
            if let Some((_, _, existing_full)) = &best_container {
                if symbol.full_range.len() < existing_full.len() {
                    best_container =
                        Some((Name::new(&*symbol.name), symbol.name_range, symbol.full_range));
                }
            } else {
                best_container =
                    Some((Name::new(&*symbol.name), symbol.name_range, symbol.full_range));
            }
        }

        let Some((caller_name, caller_selection_range, caller_full_range)) = best_container else {
            // Reference is at module level, not inside a function — skip.
            continue;
        };

        let key = (ref_file, caller_selection_range.start());
        callers
            .entry(key)
            .and_modify(|(_, ranges)| ranges.push(ref_range))
            .or_insert_with(|| {
                let detail = ty_module_resolver::file_to_module(db, ref_file)
                    .map(|m| m.name(db).to_string());
                (
                    CallHierarchyItem {
                        name: caller_name,
                        detail,
                        file: ref_file,
                        full_range: caller_full_range,
                        selection_range: caller_selection_range,
                    },
                    vec![ref_range],
                )
            });
    }

    callers
        .into_values()
        .map(|(from, from_ranges)| IncomingCall { from, from_ranges })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{CursorTest, cursor_test};

    #[test]
    fn prepare_call_hierarchy_on_function_def() {
        let test = cursor_test(
            r#"
            def hel<CURSOR>lo():
                pass
            "#,
        );

        let item = test.prepare_call_hierarchy().unwrap();
        insta::assert_snapshot!(snapshot(&test.db, &[item]), @"/main.py:7:12 hello :: main");
    }

    #[test]
    fn prepare_call_hierarchy_on_function_call() {
        let test = cursor_test(
            r#"
            def hello():
                pass

            hel<CURSOR>lo()
            "#,
        );

        let item = test.prepare_call_hierarchy().unwrap();
        insta::assert_snapshot!(snapshot(&test.db, &[item]), @"/main.py:7:12 hello :: main");
    }

    #[test]
    fn prepare_call_hierarchy_on_method_def() {
        let test = cursor_test(
            r#"
            class MyClass:
                def my_me<CURSOR>thod(self):
                    pass
            "#,
        );

        let item = test.prepare_call_hierarchy().unwrap();
        insta::assert_snapshot!(snapshot(&test.db, &[item]), @"/main.py:22:31 my_method :: main");
    }

    #[test]
    fn prepare_call_hierarchy_on_non_function() {
        let test = cursor_test(
            r#"
            x = 4<CURSOR>2
            "#,
        );

        assert!(test.prepare_call_hierarchy().is_none());
    }

    #[test]
    fn prepare_call_hierarchy_on_class() {
        let test = cursor_test(
            r#"
            class MyC<CURSOR>lass:
                pass
            "#,
        );

        assert!(test.prepare_call_hierarchy().is_none());
    }

    fn snapshot(db: &dyn Db, items: &[CallHierarchyItem]) -> String {
        items
            .iter()
            .map(|item| {
                let mut string = format!(
                    "{path}:{start}:{end} {name}",
                    path = item.file.path(db),
                    start = item.selection_range.start().to_usize(),
                    end = item.selection_range.end().to_usize(),
                    name = item.name,
                );
                if let Some(ref detail) = item.detail {
                    string = format!("{string} :: {detail}");
                }
                string
            })
            .collect::<Vec<String>>()
            .join("\n")
    }

    #[test]
    fn incoming_calls_simple() {
        let test = cursor_test(
            r#"
            def tar<CURSOR>get():
                pass

            def caller_a():
                target()

            def caller_b():
                target()
                target()
            "#,
        );

        let mut incoming = test.incoming_calls();
        incoming.sort_by(|a, b| a.from.name.cmp(&b.from.name));
        insta::assert_snapshot!(snapshot_incoming(&test.db, &incoming), @r"
        caller_a calls from /main.py at [49..55]
        caller_b calls from /main.py at [77..83, 92..98]
        ");
    }

    #[test]
    fn incoming_calls_no_callers() {
        let test = cursor_test(
            r#"
            def tar<CURSOR>get():
                pass
            "#,
        );

        let incoming = test.incoming_calls();
        assert!(incoming.is_empty());
    }

    #[test]
    fn incoming_calls_cross_function() {
        let test = cursor_test(
            r#"
            def tar<CURSOR>get():
                pass

            def wrapper():
                def inner():
                    target()
                inner()
            "#,
        );

        let incoming = test.incoming_calls();
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].from.name.as_str(), "inner");
    }

    #[test]
    fn outgoing_calls_simple() {
        let test = cursor_test(
            r#"
            def foo():
                pass

            def bar():
                pass

            def tar<CURSOR>get():
                foo()
                bar()
                foo()
            "#,
        );

        let mut outgoing = test.outgoing_calls();
        outgoing.sort_by(|a, b| a.to.name.cmp(&b.to.name));
        insta::assert_snapshot!(snapshot_outgoing(&test.db, &outgoing), @r"
        bar called at /main.py [113..116]
        foo called at /main.py [97..100, 125..128]
        ");
    }

    #[test]
    fn outgoing_calls_no_calls() {
        let test = cursor_test(
            r#"
            def tar<CURSOR>get():
                x = 42
            "#,
        );

        let outgoing = test.outgoing_calls();
        assert!(outgoing.is_empty());
    }

    #[test]
    fn outgoing_calls_method() {
        let test = cursor_test(
            r#"
            def helper():
                pass

            class MyClass:
                def my_me<CURSOR>thod(self):
                    helper()
            "#,
        );

        let outgoing = test.outgoing_calls();
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].to.name.as_str(), "helper");
    }

    fn snapshot_outgoing(db: &dyn Db, calls: &[OutgoingCall]) -> String {
        calls
            .iter()
            .map(|call| {
                let ranges: Vec<String> = call
                    .from_ranges
                    .iter()
                    .map(|r| format!("{}..{}", r.start().to_usize(), r.end().to_usize()))
                    .collect();
                format!(
                    "{name} called at {path} [{ranges}]",
                    name = call.to.name,
                    path = call.to.file.path(db),
                    ranges = ranges.join(", "),
                )
            })
            .collect::<Vec<String>>()
            .join("\n")
    }

    fn snapshot_incoming(db: &dyn Db, calls: &[IncomingCall]) -> String {
        calls
            .iter()
            .map(|call| {
                let ranges: Vec<String> = call
                    .from_ranges
                    .iter()
                    .map(|r| format!("{}..{}", r.start().to_usize(), r.end().to_usize()))
                    .collect();
                format!(
                    "{name} calls from {path} at [{ranges}]",
                    name = call.from.name,
                    path = call.from.file.path(db),
                    ranges = ranges.join(", "),
                )
            })
            .collect::<Vec<String>>()
            .join("\n")
    }

    impl CursorTest {
        fn prepare_call_hierarchy(&self) -> Option<CallHierarchyItem> {
            prepare_call_hierarchy(&self.db, self.cursor.file, self.cursor.offset)
        }

        fn incoming_calls(&self) -> Vec<IncomingCall> {
            call_hierarchy_incoming(&self.db, self.cursor.file, self.cursor.offset)
        }

        fn outgoing_calls(&self) -> Vec<OutgoingCall> {
            call_hierarchy_outgoing(&self.db, self.cursor.file, self.cursor.offset)
        }
    }
}
