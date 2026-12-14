fn main() {
    let mut b = Vec::new();
    std::io::Read::read_to_end(&mut std::io::stdin(), &mut b).unwrap();
    std::fs::write(
        std::env::args().nth(1).unwrap(),
        epic_rs::sys::seal(b).unwrap(),
    )
    .unwrap();
}
