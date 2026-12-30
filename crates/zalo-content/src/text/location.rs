//! Location coordinate parsing and slippy-map tile projection helpers.

use zalo_domain::model::message::Attachment;

/// Extract `(lat, lon)` coordinates from `"10.77,106.70"` or Google Maps query parameters.
pub fn parse_lat_lon(att: &Attachment) -> Option<(f64, f64)> {
    fn from_pair(s: &str) -> Option<(f64, f64)> {
        let mut parts = s.split(',');
        let lat: f64 = parts.next()?.trim().parse().ok()?;
        let lon: f64 = parts
            .next()?
            .trim()
            .split(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+')
            .next()?
            .parse()
            .ok()?;
        if (-85.0..=85.0).contains(&lat)
            && (-180.0..=180.0).contains(&lon)
            && (lat != 0.0 || lon != 0.0)
        {
            Some((lat, lon))
        } else {
            None
        }
    }
    for cand in [&att.href, &att.detail] {
        if let Some(pair) = from_pair(cand) {
            return Some(pair);
        }
    }
    for marker in ["q=", "query=", "ll=", "@"] {
        if let Some(pos) = att.url.find(marker) {
            let tail = &att.url[pos + marker.len()..];
            if let Some(pair) = from_pair(tail) {
                return Some(pair);
            }
        }
    }
    None
}

/// Project `(lat, lon)` at zoom `z` into `(tile_x, tile_y)` coordinates.
pub fn lat_lon_to_tile(lat: f64, lon: f64, z: u32) -> (i32, i32) {
    let n = (1u64 << z) as f64;
    let xf = (lon + 180.0) / 360.0 * n;
    let lat_rad = lat.to_radians();
    let yf = (1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / std::f64::consts::PI) / 2.0 * n;
    (xf.floor() as i32, yf.floor() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lat_lon_from_detail_and_maps_url() {
        let att = Attachment {
            detail: "10.7769, 106.7009".into(),
            ..Default::default()
        };
        assert_eq!(parse_lat_lon(&att), Some((10.7769, 106.7009)));

        let url_att = Attachment {
            url: "https://maps.google.com/?q=21.0285,105.8542&z=15".into(),
            ..Default::default()
        };
        assert_eq!(parse_lat_lon(&url_att), Some((21.0285, 105.8542)));

        let zero = Attachment {
            href: "0,0".into(),
            ..Default::default()
        };
        assert_eq!(parse_lat_lon(&zero), None);
    }
}
