//! Expansion of associated items

use std::mem;

use base_db::SourceDatabase;
use base_db::CrateCfg;
use cfg::CfgCheck;
use hir_expand::{
    AstId, AttrMacroAttrIds, ExpandTo, HirFileId, InFile, Intern, Lookup, MacroCallKind,
    MacroDefKind,
    mod_path::ModPath,
    name::{AsName, Name},
    span_map::SpanMap,
};
use intern::Interned;
use span::AstIdMap;
use syntax::{
    AstNode,
    ast::{self, HasModuleItem, HasName},
};
use thin_vec::ThinVec;

use crate::{
    AssocItemId, AstIdWithPath, ConstLoc, FunctionId, FunctionLoc, ImplId, ItemContainerId,
    ItemLoc, MacroCallId, ModuleId, TraitId, TypeAliasId, TypeAliasLoc,
    item_tree::AttrsOrCfg,
    macro_call_as_call_id,
    nameres::{
        DefMap, LocalDefMap, MacroSubNs,
        attr_resolution::ResolvedAttr,
        diagnostics::{DefDiagnostic, DefDiagnostics},
    },
};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TraitItems {
    pub items: Box<[(Name, AssocItemId)]>,
    // `ThinVec` as the vec is usually empty anyways
    pub macro_calls: ThinVec<(AstId<ast::Item>, MacroCallId)>,
}

#[salsa::tracked]
impl TraitItems {
    #[inline]
    pub(crate) fn query(db: &dyn SourceDatabase, tr: TraitId) -> &TraitItems {
        &Self::query_with_diagnostics(db, tr).0
    }

    #[salsa::tracked(returns(ref), persist)]
    #[allow(unused_lifetimes, reason = "Salsa's persisted method input assertion adds a lifetime to lifetime-free IDs")]
    pub fn query_with_diagnostics(
        db: &dyn SourceDatabase,
        tr: TraitId,
    ) -> (TraitItems, DefDiagnostics) {
        let _p = tracing::info_span!("trait_items_with_diagnostics_query").entered();
        let ItemLoc { container: module_id, id: ast_id } = *tr.lookup(db);
        let ast_id_map = ast_id.file_id.ast_id_map(db);
        // An id a saved state holds can name a trait an edit has since removed, and the save's
        // verification asks about every persisted memo: it has no items.
        let node = match ast_id_map.try_get(ast_id.value) {
            Ok(node) => node,
            Err(stale) => {
                tracing::debug!(
                    target: "cordial::nameres",
                    item = "trait",
                    file = ?ast_id.file_id,
                    error = %stale,
                    "a saved id names an item that is not in its file"
                );
                return (
                    TraitItems { macro_calls: ThinVec::new(), items: Box::default() },
                    DefDiagnostics::new(vec![]),
                );
            }
        };
        if !module_is_in_force(db, module_id, "trait") {
            return (
                TraitItems { macro_calls: ThinVec::new(), items: Box::default() },
                DefDiagnostics::new(vec![]),
            );
        }
        let source = ast_id.with_value(node).to_node(db);
        if source.eq_token().is_some() {
            // FIXME(trait-alias) probably needs special handling here
            return (
                TraitItems { macro_calls: ThinVec::new(), items: Box::default() },
                DefDiagnostics::new(vec![]),
            );
        }

        let collector =
            AssocItemCollector::new(db, module_id, ItemContainerId::TraitId(tr), ast_id.file_id);
        let (items, macro_calls, diagnostics) = collector.collect(source.assoc_item_list());

        (TraitItems { macro_calls, items }, DefDiagnostics::new(diagnostics))
    }

    pub fn associated_types(&self) -> impl Iterator<Item = TypeAliasId> + '_ {
        self.items.iter().filter_map(|(_name, item)| match item {
            AssocItemId::TypeAliasId(t) => Some(*t),
            _ => None,
        })
    }

    pub fn associated_type_by_name(&self, name: &Name) -> Option<TypeAliasId> {
        self.items.iter().find_map(|(item_name, item)| match item {
            AssocItemId::TypeAliasId(t) if item_name == name => Some(*t),
            _ => None,
        })
    }

    pub fn method_by_name(&self, name: &Name) -> Option<FunctionId> {
        self.items.iter().find_map(|(item_name, item)| match item {
            AssocItemId::FunctionId(t) if item_name == name => Some(*t),
            _ => None,
        })
    }

    pub fn assoc_item_by_name(&self, name: &Name) -> Option<AssocItemId> {
        self.items.iter().find_map(|&(ref item_name, item)| match item {
            AssocItemId::FunctionId(_) if item_name == name => Some(item),
            AssocItemId::TypeAliasId(_) if item_name == name => Some(item),
            AssocItemId::ConstId(_) if item_name == name => Some(item),
            _ => None,
        })
    }

    pub fn macro_calls(&self) -> impl Iterator<Item = (AstId<ast::Item>, MacroCallId)> + '_ {
        self.macro_calls.iter().copied()
    }
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ImplItems {
    pub items: Box<[(Name, AssocItemId)]>,
    // `ThinVec` as the vec is usually empty anyways
    pub macro_calls: ThinVec<(AstId<ast::Item>, MacroCallId)>,
}

/// The names and ids of the items of an impl, as a query of their own and saved with the database: what asks for an impl's items (the lookup of a method by name, the inference of a
/// body) depends on this answer and not on `ImplItems::of`, whose value also holds the attribute macro calls of the items. A flip of an atom that a `cfg_attr` names makes the calls
/// differ and the items what they were, so what read the items is not run again.
#[salsa::tracked(returns(ref), persist)]
pub fn impl_assoc_items(db: &dyn SourceDatabase, id: ImplId) -> Box<[(Name, AssocItemId)]> {
    ImplItems::of(db, id).0.items.clone()
}

#[salsa::tracked]
impl ImplItems {
    #[salsa::tracked(returns(ref), persist)]
    #[allow(unused_lifetimes, reason = "Salsa's persisted method input assertion adds a lifetime to lifetime-free IDs")]
    pub fn of(db: &dyn SourceDatabase, id: ImplId) -> (ImplItems, DefDiagnostics) {
        let _p = tracing::info_span!("impl_items_with_diagnostics_query").entered();
        let ItemLoc { container: module_id, id: ast_id } = *id.lookup(db);
        // An id a saved state holds can name an impl an edit has since removed, and the save's
        // verification asks about every persisted memo: it has no items.
        let node = match ast_id.file_id.ast_id_map(db).try_get(ast_id.value) {
            Ok(node) => node,
            Err(stale) => {
                tracing::debug!(
                    target: "cordial::nameres",
                    item = "impl",
                    file = ?ast_id.file_id,
                    error = %stale,
                    "a saved id names an item that is not in its file"
                );
                return (
                    ImplItems { items: Box::default(), macro_calls: ThinVec::new() },
                    DefDiagnostics::new(vec![]),
                );
            }
        };

        if !module_is_in_force(db, module_id, "impl") {
            return (
                ImplItems { items: Box::default(), macro_calls: ThinVec::new() },
                DefDiagnostics::new(vec![]),
            );
        }
        let collector =
            AssocItemCollector::new(db, module_id, ItemContainerId::ImplId(id), ast_id.file_id);
        let source = ast_id.with_value(node).to_node(db);
        let (items, macro_calls, diagnostics) = collector.collect(source.assoc_item_list());

        (ImplItems { items, macro_calls }, DefDiagnostics::new(diagnostics))
    }
}

/// Whether the module an item is in is in the map that is in force. A state a run saved holds ids of items in modules that
/// only another cfg declares, and the memos of what they hold are asked for, and verified, in the state where the module is
/// not: such an item has no members there, and says so, where the module's lookup would panic.
fn module_is_in_force(db: &dyn SourceDatabase, module_id: ModuleId, item: &'static str) -> bool {
    let (def_map, _) = module_id.local_def_map(db);
    let present = def_map.has_module(db, module_id);
    if !present {
        tracing::debug!(
            target: "cordial::nameres",
            item,
            module = ?module_id,
            "the module of an item is not in the map in force, so it has no members"
        );
    }
    present
}

impl ImplItems {
    pub fn macro_calls(&self) -> impl Iterator<Item = (AstId<ast::Item>, MacroCallId)> + '_ {
        self.macro_calls.iter().copied()
    }
}

struct AssocItemCollector<'db> {
    db: &'db dyn SourceDatabase,
    module_id: ModuleId,
    def_map: &'db DefMap,
    local_def_map: &'db LocalDefMap,
    ast_id_map: &'db AstIdMap,
    span_map: SpanMap<'db>,
    cfg_options: CrateCfg<'db>,
    file_id: HirFileId,
    diagnostics: Vec<DefDiagnostic>,
    container: ItemContainerId,

    macro_depth: u32,
    items: Vec<(Name, AssocItemId)>,
    macro_calls: ThinVec<(AstId<ast::Item>, MacroCallId)>,
}

impl<'db> AssocItemCollector<'db> {
    fn new(
        db: &'db dyn SourceDatabase,
        module_id: ModuleId,
        container: ItemContainerId,
        file_id: HirFileId,
    ) -> Self {
        let (def_map, local_def_map) = module_id.local_def_map(db);
        Self {
            db,
            module_id,
            def_map,
            local_def_map,
            ast_id_map: file_id.ast_id_map(db),
            span_map: file_id.span_map(db),
            cfg_options: module_id.krate(db).cfg(db),
            file_id,
            container,
            items: Vec::new(),

            macro_depth: file_id.macro_expansion_depth(db),
            macro_calls: ThinVec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn collect(
        mut self,
        item_list: Option<ast::AssocItemList>,
    ) -> (Box<[(Name, AssocItemId)]>, ThinVec<(AstId<ast::Item>, MacroCallId)>, Vec<DefDiagnostic>)
    {
        if let Some(item_list) = item_list {
            for item in item_list.assoc_items() {
                self.collect_item(item);
            }
        }
        self.macro_calls.shrink_to_fit();
        (self.items.into_boxed_slice(), self.macro_calls, self.diagnostics)
    }

    fn collect_item(&mut self, item: ast::AssocItem) {
        let ast_id = self.ast_id_map.ast_id(&item);
        let attrs = match AttrsOrCfg::lower(self.db, &item, &|| &self.cfg_options as &dyn CfgCheck, self.span_map) {
            AttrsOrCfg::Enabled { attrs } => attrs,
            AttrsOrCfg::CfgDisabled(cfg) => {
                self.diagnostics.push(DefDiagnostic::unconfigured_code(
                    self.module_id,
                    InFile::new(self.file_id, ast_id.erase()),
                    cfg.0.clone(),
                    self.cfg_options.options_for(&cfg.0),
                ));
                return;
            }
        };
        let ast_id = InFile::new(self.file_id, ast_id.upcast());

        'attrs: for (attr_id, attr) in attrs.as_ref().iter() {
            let ast_id_with_path = AstIdWithPath { path: attr.path.clone(), ast_id };

            match self.def_map.resolve_attr_macro(
                self.local_def_map,
                self.db,
                self.module_id,
                ast_id_with_path,
                attr,
                attr_id,
                self.macro_depth + 1,
            ) {
                Ok(ResolvedAttr::Macro(call_id)) => {
                    let loc = call_id.loc(self.db);
                    if let MacroDefKind::ProcMacro(_, exp, _) = loc.def.kind {
                        // If there's no expander for the proc macro (e.g. the
                        // proc macro is ignored, or building the proc macro
                        // crate failed), skip expansion like we would if it was
                        // disabled. This is analogous to the handling in
                        // `DefCollector::collect_macros`.
                        if let Some(err) = exp.as_expand_error(self.module_id.krate(self.db)) {
                            self.diagnostics.push(DefDiagnostic::macro_error(
                                self.module_id,
                                ast_id,
                                (*attr.path).clone(),
                                err,
                            ));
                            continue 'attrs;
                        }
                    }

                    self.macro_calls.push((ast_id, call_id));
                    self.collect_macro_items(call_id);
                    return;
                }
                Ok(_) => (),
                Err(_) => {
                    self.diagnostics.push(DefDiagnostic::unresolved_macro_call(
                        self.module_id,
                        MacroCallKind::Attr {
                            ast_id,
                            attr_args: None,
                            censored_attr_ids: AttrMacroAttrIds::from_one(attr_id),
                        },
                        (*attr.path).clone(),
                    ));
                }
            }
        }

        self.record_item(item);
    }

    fn record_item(&mut self, item: ast::AssocItem) {
        match item {
            ast::AssocItem::Fn(function) => {
                let Some(name) = function.name() else { return };
                let ast_id = self.ast_id_map.ast_id(&function);
                let def = FunctionLoc {
                    container: self.container,
                    id: InFile::new(self.file_id, ast_id),
                }
                .intern(self.db);
                self.items.push((name.as_name(), def.into()));
            }
            ast::AssocItem::TypeAlias(type_alias) => {
                let Some(name) = type_alias.name() else { return };
                let ast_id = self.ast_id_map.ast_id(&type_alias);
                let def = TypeAliasLoc {
                    container: self.container,
                    id: InFile::new(self.file_id, ast_id),
                }
                .intern(self.db);
                self.items.push((name.as_name(), def.into()));
            }
            ast::AssocItem::Const(konst) => {
                let Some(name) = konst.name() else { return };
                let ast_id = self.ast_id_map.ast_id(&konst);
                let def =
                    ConstLoc { container: self.container, id: InFile::new(self.file_id, ast_id) }
                        .intern(self.db);
                self.items.push((name.as_name(), def.into()));
            }
            ast::AssocItem::MacroCall(call) => {
                let ast_id = self.ast_id_map.ast_id(&call);
                let ast_id = InFile::new(self.file_id, ast_id);
                let Some(path) = call.path() else { return };
                let range = path.syntax().text_range();
                let Some(path) = ModPath::from_src(self.db, path, &mut |range| {
                    self.span_map.span_for_range(range).ctx
                }) else {
                    return;
                };
                let path = Interned::new(path);
                let ctxt = self.span_map.span_for_range(range).ctx;

                let resolver = |path: &_| {
                    self.def_map
                        .resolve_path(
                            self.local_def_map,
                            self.db,
                            self.module_id,
                            path,
                            crate::item_scope::BuiltinShadowMode::Other,
                            Some(MacroSubNs::Bang),
                        )
                        .0
                        .take_macros()
                        .map(|it| it.definition(self.db))
                };
                match macro_call_as_call_id(
                    self.db,
                    ast_id,
                    &path,
                    ctxt,
                    ExpandTo::Items,
                    self.module_id.krate(self.db),
                    self.macro_depth + 1,
                    self.def_map.recursion_limit(self.db),
                    resolver,
                    &mut |ptr, call_id| {
                        self.macro_calls.push((ptr.map(|(_, it)| it.upcast()), call_id))
                    },
                ) {
                    // FIXME: Expansion error?
                    Ok(call_id) => match call_id.value {
                        Some(call_id) => {
                            self.macro_calls.push((ast_id.upcast(), call_id));
                            self.collect_macro_items(call_id);
                        }
                        None => (),
                    },
                    Err(_) => {
                        self.diagnostics.push(DefDiagnostic::unresolved_macro_call(
                            self.module_id,
                            MacroCallKind::FnLike {
                                ast_id,
                                expand_to: ExpandTo::Items,
                                eager: None,
                            },
                            (*path).clone(),
                        ));
                    }
                }
            }
        }
    }

    fn collect_macro_items(&mut self, macro_call_id: MacroCallId) {
        if self.macro_depth > self.def_map.recursion_limit(self.db) {
            tracing::warn!("macro expansion is too deep");
            return;
        }

        let (syntax, span_map) = &macro_call_id.parse_macro_expansion(self.db).value;
        let old_file_id = mem::replace(&mut self.file_id, macro_call_id.into());
        let old_ast_id_map = mem::replace(&mut self.ast_id_map, self.file_id.ast_id_map(self.db));
        let old_span_map = mem::replace(&mut self.span_map, SpanMap::ExpansionSpanMap(span_map));
        self.macro_depth += 1;

        let items = ast::MacroItems::cast(syntax.syntax_node()).expect("not `MacroItems`");
        for item in items.items() {
            let item = match item {
                ast::Item::Fn(it) => ast::AssocItem::from(it),
                ast::Item::Const(it) => it.into(),
                ast::Item::TypeAlias(it) => it.into(),
                ast::Item::MacroCall(it) => it.into(),
                // FIXME: Should error on disallowed item kinds.
                _ => continue,
            };
            self.collect_item(item);
        }

        self.macro_depth -= 1;
        self.file_id = old_file_id;
        self.ast_id_map = old_ast_id_map;
        self.span_map = old_span_map;
    }
}
