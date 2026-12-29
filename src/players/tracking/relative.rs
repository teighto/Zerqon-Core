//! Java 26.3 relative player updates. Always use the previously published
//! baseline, including when a viewer has just received an absolute spawn.
use super::{Position, entity_packets::angle};
use zerqon_protocol::codec::put_varint;

fn fixed(value: f64) -> i64 {
    // Math.round chooses the higher integer on ties, including negative ties.
    let scaled = value * 4096.0;
    let floor = scaled.floor();
    floor as i64 + i64::from(scaled - floor >= 0.5)
}

pub(super) fn movement(id: i32, before: Position, now: Position) -> Option<Vec<u8>> {
    let mut delta = [0i16; 3];
    for (i, d) in delta.iter_mut().enumerate() {
        *d = fixed(now.xyz[i])
            .checked_sub(fixed(before.xyz[i]))?
            .try_into()
            .ok()?;
    }
    let position = delta != [0; 3];
    let rotation = [angle(now.yaw), angle(now.pitch)];
    let rotate = !position || rotation != [angle(before.yaw), angle(before.pitch)];
    let mut out = Vec::with_capacity(15);
    out.push(if !position {
        57
    } else if rotate {
        55
    } else {
        54
    });
    put_varint(id, &mut out);
    out.push(u8::from(now.on_ground)); // Linear path, zero intermediate steps.
    if position {
        for d in delta {
            out.extend_from_slice(&d.to_be_bytes());
        }
    }
    if rotate {
        out.extend_from_slice(&rotation);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_java_26_3_linear_and_rotation_packets() {
        let start = Position::default();
        let [x, y, z] = start.xyz;
        let mut end = Position {
            xyz: [x - 1. / 4096., y, z + 0.0625],
            on_ground: true,
            ..start
        };
        assert_eq!(
            movement(300, start, end).unwrap(),
            [54, 172, 2, 1, 255, 255, 0, 0, 1, 0]
        );
        end.yaw = 90.;
        end.pitch = -45.;
        assert_eq!(
            movement(300, start, end).unwrap(),
            [55, 172, 2, 1, 255, 255, 0, 0, 1, 0, 64, 224]
        );
        end.xyz = start.xyz;
        assert_eq!(movement(300, start, end).unwrap(), [57, 172, 2, 1, 64, 224]);
    }
    #[test]
    fn big_movements_use_absolute_sync_and_small_steps_do_not_drift() {
        let mut at = Position {
            xyz: [-120.0, 64., 0.],
            ..Position::default()
        };
        let mut received = fixed(at.xyz[0]);
        for i in 1..=12_000 {
            let next = Position {
                xyz: [-120. + i as f64 / 50., 64., 0.],
                ..at
            };
            let packet = movement(42, at, next).unwrap();
            assert_eq!(packet[0], 54);
            received += i64::from(i16::from_be_bytes([packet[3], packet[4]]));
            assert_eq!(received, fixed(next.xyz[0]));
            at = next;
        }
        assert_eq!(fixed(-0.5 / 4096.), 0);
        assert_eq!(fixed(-1.5 / 4096.), -1);
        for (offset, relative) in [(-8., true), (8., false), (-8.001, false), (7.999, true)] {
            let end = Position {
                xyz: [at.xyz[0] + offset, 64., 0.],
                ..at
            };
            assert_eq!(movement(42, at, end).is_some(), relative);
        }
    }
}
