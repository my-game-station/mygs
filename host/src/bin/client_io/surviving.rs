//! An unplugged controller is dropped from the input set; the session continues.
use anyhow::Result;

/// Reads every device. A device for which `droppable` holds is removed when its
/// read fails (an unplugged controller); any other failure ends the session.
pub fn read_surviving<T, S>(
    devices: &mut Vec<T>,
    mut read: impl FnMut(&mut T) -> Result<S>,
    droppable: impl Fn(&T) -> bool,
) -> Result<Vec<S>> {
    let mut states = Vec::with_capacity(devices.len());
    let mut index = 0;
    while index < devices.len() {
        match read(&mut devices[index]) {
            Ok(state) => {
                states.push(state);
                index += 1;
            }
            Err(error) if droppable(&devices[index]) => {
                eprintln!("MyGS input: controller disconnected: {error:#}");
                devices.remove(index);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(states)
}
#[cfg(test)]
mod tests {
    use super::*;

    // (is a controller, reads fail)
    fn read(device: &mut (bool, bool)) -> Result<u8> {
        anyhow::ensure!(!device.1, "No such device");
        Ok(u8::from(device.0))
    }
    #[test]
    fn an_unplugged_controller_is_dropped_and_the_rest_are_read() -> Result<()> {
        let mut devices = vec![(false, false), (true, true), (true, false)];
        let states = read_surviving(&mut devices, read, |device| device.0)?;
        assert_eq!(states, vec![0, 1]);
        assert_eq!(devices, vec![(false, false), (true, false)]);
        Ok(())
    }
    #[test]
    fn a_failing_keyboard_still_ends_the_session() {
        let mut devices = vec![(false, true)];
        assert!(read_surviving(&mut devices, read, |device| device.0).is_err());
        assert_eq!(devices.len(), 1);
    }
}
