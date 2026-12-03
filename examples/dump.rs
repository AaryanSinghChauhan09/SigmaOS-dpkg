use sigmaos_dpkg::{read_control, DebArchive};
fn main() {
    let path = std::env::args().nth(1).expect("usage: dump <file.deb>");
    let bytes = std::fs::read(&path).unwrap();
    let archive = DebArchive::parse(&bytes).unwrap();
    println!(
        "members: {:?}",
        archive.members.iter().map(|m| &m.name).collect::<Vec<_>>()
    );
    let ctrl = read_control(&bytes).unwrap();
    for (k, v) in &ctrl.fields {
        println!("{k}: {v}");
    }
    println!(
        "data files: {}",
        archive.data_files().map(|v| v.len()).unwrap_or(0)
    );
}
