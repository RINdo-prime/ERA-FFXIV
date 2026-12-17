//! W14a offline converter. All paths are caller supplied, no client discovery fallback.
use ironworks::{
    sqpack::{Install, SqPack},
    Ironworks,
};
use std::{env, path::Path, sync::Arc};
mod codex;
mod compare;
#[allow(dead_code)]
#[path = "../../../../../crates/er-ffxiv-core/src/companion_3d/havok.rs"]
mod havok;
mod hkx;
#[allow(dead_code)]
#[path = "../../../../../crates/er-ffxiv-core/src/companion_3d/mdl.rs"]
mod mdl;
mod pipeline;
mod retarget;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, String>;
fn read(iw: &Ironworks, path: &str) -> Result<Vec<u8>> {
    iw.file(path).map_err(|e| format!("{path}: {e}"))
}
fn client(root: &str) -> Result<Arc<Ironworks>> {
    let root = Path::new(root)
        .canonicalize()
        .map_err(|e| format!("{root}: {e}"))?;
    let root = if root.join("sqpack").is_dir() {
        root.parent().ok_or("invalid game dir")?
    } else {
        &root
    };
    if !root.join("game/sqpack/ffxiv").is_dir() {
        return Err(format!("Missing game/sqpack/ffxiv under {root:?}"));
    }
    Ok(Arc::new(
        Ironworks::new().with_resource(SqPack::new(Install::at(root))),
    ))
}
fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    std::fs::File::create_new(path)
        .and_then(|mut f| f.write_all(data))
        .map_err(|e| format!("{path:?}: {e}"))
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice(){
        [arg,..] if arg.starts_with("--")=>ffxiv_mdl_reader::cli::run(),
        [op,dir,actual,reference] if op=="verify"=>compare::verify(Path::new(dir),Path::new(actual),Path::new(reference)),
        [op,ff,out,dummy] if op=="codex"=>codex::build(client(ff)?.as_ref(),Path::new(out),Path::new(dummy)),
        [op,ff,game,packer,rig,out] if op=="animations"=>pipeline::build(client(ff)?.as_ref(),game,packer,Path::new(rig),Path::new(out)),
        _=>Err("usage: era-asset-extract animations <FFXIV> <Game> <packer> <rig> <new-dir> | codex <FFXIV> <out.json> <dummy.tsv> | verify <rig> <actual> <reference> | --mdl ...".into())
    }
}
