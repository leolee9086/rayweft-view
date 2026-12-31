fn main() -> anyhow::Result<()> {
    d5_core::run(d5_core::Kind::Material, d5_core::material::load)
}
