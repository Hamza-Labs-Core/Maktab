#![cfg(feature = "fixtures")]
slint::include_modules!();
#[test]
fn connected_root_compiles_without_selecting_a_platform() {
    fn component<T: slint::ComponentHandle>() {}
    component::<Host>();
}
