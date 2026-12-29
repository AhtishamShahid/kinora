#[inline(never)] fn nth(a: i32, b: i32, i: i32) -> bool { if a == 0 { return i == b; } let d = i - b; d % a == 0 && d / a >= 0 }
fn main(){ let v: Vec<i32> = std::env::args().skip(1).map(|x| x.parse().unwrap()).collect(); println!("{}", nth(v[0],v[1],v[2])); }
