//! Outside a running application the helper returns an error, never a panic.

use package_toolkit_for_rust_laravel::app::NoApplication;

#[tokio::test]
async fn the_helper_errors_outside_an_application() {
    match kubernetes_api_for_rust_laravel::kubernetes().await {
        Err(error) => assert!(error.downcast_ref::<NoApplication>().is_some(), "{error}"),
        Ok(_) => panic!("resolved outside an application"),
    }
}
