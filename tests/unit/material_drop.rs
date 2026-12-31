//! 拖入材质文件只驱动面板的 egui 帧与导入器声明：不建窗口、不读素材、不提交编辑。
use super::*;
use egui::{Event, Pos2, RawInput, Rect, Shape, Ui, vec2};
use rayweft_material_api::{Edit, Entry, Factors, MaterialService, Materials, Recipe, Snapshot};
use rayweft_material_panel::{MaterialPanel, PanelClient};
use std::sync::Arc;

struct Swatches(Arc<Snapshot>);
impl MaterialService for Swatches {
    fn snapshot(&self) -> Option<Arc<Snapshot>> {
        Some(self.0.clone())
    }
    fn submit(&self, _: u64, _: Edit) -> Result<()> {
        panic!("拖入文件在绘制期间不得写入材质历史")
    }
}

/// 系统拖放交给 egui 的文件句柄。测试只提供路径，不读内容。
#[derive(Debug)]
struct Dropped(std::path::PathBuf);
impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> std::result::Result<Vec<u8>, String> {
        Err("拖放测试不读取文件".into())
    }
}

fn panel() -> (MaterialPanel, PanelClient) {
    let value = Factors {
        color: [0.84, 0.91, 0.95],
        metallic: 0.,
        roughness: 0.03,
    };
    let entries = (1..=25)
        .map(|n| {
            let mut recipe = Recipe::default();
            recipe.settings.rough = value.roughness;
            Entry {
                value,
                original: value,
                recipe,
                changed: false,
                albedo: None,
                name: if n == 17 {
                    "17 · 白色烤漆".into()
                } else {
                    format!("{n} · 亚光金属与拉丝样板 · 加长名称用于检查省略")
                },
            }
        })
        .collect();
    let api = Swatches(Arc::new(Snapshot {
        document: 1,
        enabled: true,
        entries,
        height_note: None,
    }));
    let mut panel = MaterialPanel::default();
    panel.open = true;
    panel.selected = 16;
    (panel, PanelClient(Arc::new(Materials(Arc::new(api)))))
}

fn frame(
    ctx: &egui::Context,
    [w, h]: [f32; 2],
    events: Vec<Event>,
    dropped: Vec<egui::DroppedFileHandle>,
    mut draw: impl FnMut(&mut Ui),
) -> egui::FullOutput {
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w, h))),
        system_theme: Some(egui::Theme::Light),
        events,
        dropped_files: dropped,
        ..Default::default()
    };
    crate::ui_frame::run(ctx, raw, |root| {
        egui::CentralPanel::default().show(root, |ui| draw(ui));
    })
}

fn label(output: &egui::FullOutput, text: &str) -> Rect {
    fn locate(s: &Shape, text: &str) -> Option<Rect> {
        match s {
            Shape::Text(t) if t.galley.text().contains(text) => Some(t.visual_bounding_rect()),
            Shape::Vec(group) => group.iter().find_map(|s| locate(s, text)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|s| locate(&s.shape, text).filter(|r| s.clip_rect.contains(r.center())))
        .unwrap_or_else(|| panic!("未绘制：{text}"))
}

fn press(at: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    }
}

fn dropped(path: &std::path::Path) -> Vec<egui::DroppedFileHandle> {
    vec![Arc::new(Dropped(path.to_path_buf())) as egui::DroppedFileHandle]
}

#[test]
fn drop_over_current_row_targets_that_row() {
    let ctx = crate::panel::ui_context();
    let (mut panel, client) = panel();
    let path = std::path::PathBuf::from("D:/素材/胡桃木.mtlx");
    let page = frame(&ctx, [420., 700.], vec![], vec![], |ui| {
        panel.show(ui, &client, true);
    });
    let at = label(&page, "白色烤漆").center();
    // 指针停在第 17 行按钮上时拖入：目标就是这一行，而不是列表顺序或旧选区。
    frame(
        &ctx,
        [420., 700.],
        vec![Event::PointerMoved(at)],
        dropped(&path),
        |ui| {
            panel.show(ui, &client, true);
        },
    );
    assert_eq!(panel.take_dropped(), Some((16, path)));
    // 一次拖放只交付一次。
    assert_eq!(panel.take_dropped(), None);
}

#[test]
fn drop_away_from_rows_targets_the_shown_row() {
    let ctx = crate::panel::ui_context();
    let (mut panel, client) = panel();
    let path = std::path::PathBuf::from("D:/素材/胡桃木.mtlx");
    frame(
        &ctx,
        [420., 700.],
        vec![Event::PointerMoved(Pos2::new(4., 4.))],
        dropped(&path),
        |ui| {
            panel.show(ui, &client, true);
        },
    );
    assert_eq!(panel.take_dropped(), Some((16, path)));
}

#[test]
fn drop_on_list_row_targets_the_row_under_the_pointer() {
    let ctx = crate::panel::ui_context();
    let (mut panel, client) = panel();
    let path = std::path::PathBuf::from("D:/素材/胡桃木.mtlx");
    let page = frame(&ctx, [420., 900.], vec![], vec![], |ui| {
        panel.show(ui, &client, true);
    });
    let at = label(&page, "白色烤漆").center();
    // 点击当前行按钮打开材质列表，再画一帧取得列表行。
    frame(
        &ctx,
        [420., 900.],
        vec![Event::PointerMoved(at), press(at, true), press(at, false)],
        vec![],
        |ui| {
            panel.show(ui, &client, true);
        },
    );
    let list = frame(&ctx, [420., 900.], vec![], vec![], |ui| {
        panel.show(ui, &client, true);
    });
    let row = label(&list, "05    5 · 亚光金属").center();
    frame(
        &ctx,
        [420., 900.],
        vec![Event::PointerMoved(row)],
        dropped(&path),
        |ui| {
            panel.show(ui, &client, true);
        },
    );
    assert_eq!(panel.take_dropped(), Some((4, path)));
}

#[test]
fn material_formats_come_from_installed_importers() {
    let mut importer = Importers::default();
    // 与生产装配一致：USDZ 同时声明为模型和单材质，视口选择模型。
    importer.register(rayweft_view::archive::Usd).unwrap();
    let formats = importer.material_extensions();
    assert!(formats.iter().any(|e| e == "usdz"), "内置 USDZ 单材质文件");
    assert!(formats.iter().any(|e| e == "mtlx"), "内置 MaterialX");
    // 材质面板是明确的材质入口：USDZ 单材质文件也可以拖入。
    assert!(is_material_file(
        &importer,
        std::path::Path::new("胡桃木.USDZ")
    ));
    assert!(is_material_file(
        &importer,
        std::path::Path::new("胡桃木.mtlx")
    ));
    assert!(!is_material_file(
        &importer,
        std::path::Path::new("贴图.png")
    ));
    assert!(!is_material_file(&importer, std::path::Path::new("无后缀")));
    // 视口拖放只接管不与模型冲突的材质文件，USDZ 仍按模型打开。
    assert!(importer.accepts_material_drop(std::path::Path::new("胡桃木.mtlx")));
    assert!(!importer.accepts_material_drop(std::path::Path::new("家具.usdz")));
    assert!(!importer.accepts_material_drop(std::path::Path::new("贴图.png")));
}
