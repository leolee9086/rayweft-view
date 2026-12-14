//! Native rendering components for Rayweft View.
#[macro_export]
macro_rules! diagnostic { ($($t:tt)*)=>{{
    static STDIO:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
    if *STDIO.get_or_init(||std::env::args_os().nth(1).is_some_and(|arg|arg=="--mcp")){eprintln!($($t)*);}else{std::println!($($t)*);}
}} }
pub mod archive;
pub mod cache;
pub mod camera;
pub mod catalog;
pub mod environment;
pub mod extract;
mod fbx;
mod formats;
pub mod ies;
pub mod import;
pub mod light_rig;
pub mod materials;
pub mod native;
pub mod preview;
pub mod scene;
mod sketchup;
pub mod texture_plugins;
pub mod trace;
pub mod view_tools;
