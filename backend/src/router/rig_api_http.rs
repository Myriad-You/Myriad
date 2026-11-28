//! The rig API (`/rig-api/v1/*`, a tenant's API key) and the site admin's
//! management of it (`/api/admin/rig-api/*`, a site admin's session).
use super::*;

pub(crate) fn build_rig_api_router(
    app_state: crate::state::AppState,
) -> Router<crate::state::AppState> {
    use axum::middleware::from_fn_with_state;
    use axum::routing::{any, delete, put};
    let admin = || from_fn_with_state(app_state.clone(), middleware::auth::admin_middleware);
    let jobs = api::merope_rig::rig_api_jobs::PICTURE_MAX_BYTES;
    let tenant = Router::<crate::state::AppState>::new()
        .route("/me", get(api::rig_api::me))
        .route(
            "/pictures",
            axum::routing::post(api::merope_rig::rig_api_jobs::supply)
                .layer(axum::extract::DefaultBodyLimit::max(jobs)),
        )
        .route(
            "/jobs",
            get(api::merope_rig::rig_api_jobs::list_jobs)
                .post(api::merope_rig::rig_api_jobs::create_job),
        )
        .route("/jobs/{id}", get(api::merope_rig::rig_api_jobs::get_job))
        .route(
            "/jobs/{id}/cancel",
            axum::routing::post(api::merope_rig::rig_api_jobs::cancel_job),
        )
        .route(
            "/jobs/{id}/result/{part}",
            get(api::merope_rig::rig_api_jobs::get_result),
        )
        .route_layer(from_fn_with_state(
            app_state.clone(),
            middleware::rig_api_key::rig_api_key_auth,
        ));
    Router::<crate::state::AppState>::new()
        .nest(api::rig_api::PREFIX, tenant)
        // Inside the route graph, so the layers on it (the per-address
        // limit) see a path the rig API does not have.
        .route(api::rig_api::PATH_SPACE, any(api::rig_api::not_found))
        .route(
            &format!("{}/{{*rest}}", api::rig_api::PATH_SPACE),
            any(api::rig_api::not_found),
        )
        .route(
            "/api/admin/rig-api/tenants",
            get(api::rig_api::admin::list_tenants)
                .post(api::rig_api::admin::create_tenant)
                .route_layer(admin()),
        )
        .route(
            "/api/admin/rig-api/tenants/{id}",
            get(api::rig_api::admin::get_tenant)
                .patch(api::rig_api::admin::update_tenant)
                .route_layer(admin()),
        )
        .route(
            "/api/admin/rig-api/tenants/{id}/limits",
            put(api::rig_api::admin::set_limits).route_layer(admin()),
        )
        .route(
            "/api/admin/rig-api/tenants/{id}/keys",
            post(api::rig_api::admin::issue_key).route_layer(admin()),
        )
        .route(
            "/api/admin/rig-api/tenants/{id}/keys/{key_id}",
            delete(api::rig_api::admin::revoke_key).route_layer(admin()),
        )
        .route(
            "/api/admin/rig-api/defaults",
            get(api::rig_api::admin::get_defaults)
                .put(api::rig_api::admin::set_defaults)
                .route_layer(admin()),
        )
}
