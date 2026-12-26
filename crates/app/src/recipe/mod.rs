//! Pure control-plane Recipe & View write-boundary module (`kernel-app::recipe`).
//!
//! Owns the sole application/daemon `OpPayload::RecipeUpsert` factory, unifies `view://`/`view_v1`
//! target protection across SQL recipe saves, crystallized materializations, and view writes,
//! and enforces strict pre-validation CAS revision binding (zero `ViewRuntimePort`).

pub mod ops;
pub mod sql_recipe;
pub mod views;

pub use ops::{
    effective_view_category, ensure_non_view_recipe_target, is_view_recipe, resolve_existing_view,
    resolve_shared_view_workstream,
};
pub use sql_recipe::{
    build_linked_recipe_materialize_fragment, save_sql_recipe, snapshot_linked_recipe_pre_eval,
    SaveSqlRecipeInput, SaveSqlRecipeOutcome,
};
pub use views::{
    classify_views, commit_view_lifecycle, commit_view_put, ViewClassifyItemOutcome,
    ViewClassifyMode, ViewClassifyOutcome, ViewLifecycleAction, ViewLifecycleInput,
    ViewLifecycleOutcome, ViewPutCommitInput, ViewPutCommitOutcome,
};
