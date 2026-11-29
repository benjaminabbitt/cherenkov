// A trait's default method used by four types (angzarr's `Driven::errno`):
// four copies, none with a row of its own for the `None` at the site. A test
// calls only the `&str` copy.
pub trait Coded {
    fn errno(&self) -> Option<u64> { None }
}

impl Coded for &str {}

pub struct Gone(pub u64);

impl Coded for Gone {}

pub struct Lost(pub String);

impl Coded for Lost {}

pub struct Away(pub [u8; 3]);

impl Coded for Away {}

/// Every copy of `errno` is reachable from here, one is called by a test.
pub fn errno_of(which: u8) -> Option<u64> {
    match which {
        0 => "plain".errno(),
        1 => Gone(1).errno(),
        2 => Lost(String::new()).errno(),
        _ => Away([0; 3]).errno(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_a_str_has_no_errno() {
        assert_eq!(errno_of(0), None);
    }
}
