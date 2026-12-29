//! Native rendering components for Rayweft View.
#[macro_export]
macro_rules! diagnostic { ($($t:tt)*)=>{{
    // 灯组和全景参数可在 --mcp 之前；启动期也必须为 JSON-RPC 保留标准输出。
    static STDIO:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
    if *STDIO.get_or_init(||std::env::args_os().skip(1).any(|arg|arg=="--mcp")){eprintln!($($t)*);}else{std::println!($($t)*);}
}} }
pub mod animation;
mod append;
pub mod archive;
#[path = "input/binding.rs"]
pub mod binding;
pub mod cache;
pub mod camera;
pub mod catalog;
pub mod clipping;
pub mod device;
pub mod display;
pub mod display_impact;
pub mod environment;
pub mod extract;
mod fbx;
mod formats;
pub mod gizmos;
pub mod hierarchy;
pub mod ies;
pub mod import;
pub mod light_rig;
pub mod materials;
mod mesh_library;
pub mod native;
pub mod picking;
pub mod preview;
mod rhino;
pub mod scene;
mod sketchup;
pub mod texture;
pub mod texture_plugins;
pub mod trace;
pub mod transforms;
pub mod view_tools;
