//! Put the given files or folders in the Recycle Bin, straight through Windows (for tests by hand).
fn main() {
    #[cfg(windows)]
    for p in std::env::args().skip(1) {
        let r = cs_platform::to_recycle_bin(std::path::Path::new(&p));
        println!("{p}: {}", r.map_or_else(|e| e.to_string(), |()| "in the bin".into()));
    }
}
