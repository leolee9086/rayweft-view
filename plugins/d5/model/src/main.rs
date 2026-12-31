fn main() -> anyhow::Result<()> {
    d5_core::run(d5_core::Kind::Model, rayweft_d5a::load)
}
