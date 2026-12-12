//! Load a local model through Cordis and report extracted geometry without a GPU.
use cordis::{BoxError, Context, PreparedPlugin};
use rayweft_view::{
    camera::Orbit,
    import::{GlbImporter, ImportPlugin},
};
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), BoxError> {
    let ctx = Context::new();
    let handle = ctx
        .spawn(PreparedPlugin::from_input(ImportPlugin, ()))
        .await?;
    let result = (|| -> Result<(), BoxError> {
        let importer = ctx.try_service::<GlbImporter>()?;
        for file in std::env::args_os().skip(1) {
            let start = std::time::Instant::now();
            let mut doc = importer.open(file.as_ref())?;
            let mesh = doc.extract()?;
            let orbit = Orbit::fit(mesh.min, mesh.max, 16. / 9.);
            println!(
                "{file:?}: {} vertices {} triangles eye={} elapsed={:?}",
                mesh.vertices.len(),
                mesh.indices.len() / 3,
                orbit.eye(),
                start.elapsed()
            );
        }
        Ok(())
    })();
    handle.dispose().await?;
    assert!(ctx.try_service::<GlbImporter>().is_err());
    result
}
