use super::*;

#[test]
fn rotation_swaps_width_and_height_and_rotating_twice_is_portrait_again() {
    for preset in PRESETS {
        let portrait = ViewportMode::Preset {
            id: preset.id,
            rotated: false,
        };
        let size = portrait.size().expect("a preset has a size");
        assert_eq!((size.width, size.height), (preset.width, preset.height));
        assert!(size.mobile, "{} is laid out as a mobile page", preset.name);
        assert_eq!(size.scale, Some(preset.scale));
        assert!(
            preset.width < preset.height,
            "{} is listed in portrait",
            preset.name
        );

        let landscape = portrait.rotated().size().expect("rotated, still sized");
        assert_eq!(
            (landscape.width, landscape.height),
            (preset.height, preset.width),
            "{} rotated",
            preset.name
        );
        assert_eq!(portrait.rotated().rotated(), portrait);
    }

    let freeform = ViewportMode::Freeform {
        width: 500,
        height: 300,
    };
    assert_eq!(
        freeform.rotated(),
        ViewportMode::Freeform {
            width: 300,
            height: 500
        }
    );
    assert_eq!(ViewportMode::Fill.rotated(), ViewportMode::Fill);
    assert_eq!(ViewportMode::Fill.size(), None);
}

#[test]
fn presets_have_unique_ids_and_are_found_by_them() {
    for (at, preset) in PRESETS.iter().enumerate() {
        assert_eq!(super::preset(preset.id), Some(preset));
        assert!(
            PRESETS[at + 1..].iter().all(|other| other.id != preset.id),
            "{} is listed twice",
            preset.id
        );
    }
    assert!(PRESETS.iter().any(|p| p.kind == DeviceKind::Phone));
    assert!(PRESETS.iter().any(|p| p.kind == DeviceKind::Tablet));
    assert_eq!(super::preset("nokia-3310"), None);
}

#[test]
fn a_freeform_size_is_rounded_and_kept_in_bounds() {
    assert_eq!(
        ViewportMode::freeform(640.4, 480.6),
        ViewportMode::Freeform {
            width: 640,
            height: 481
        }
    );
    assert_eq!(
        ViewportMode::freeform(10.0, 1e9),
        ViewportMode::Freeform {
            width: FREEFORM_MIN,
            height: FREEFORM_MAX
        }
    );
    assert_eq!(
        ViewportMode::freeform(f64::NAN, -5.0),
        ViewportMode::Freeform {
            width: FREEFORM_MIN,
            height: FREEFORM_MIN
        }
    );
}

#[test]
fn a_sized_viewport_is_centred_and_shrunk_only_to_fit() {
    // Room to spare: centred at its own size.
    let roomy = place(375, 667, 1000.0, 800.0);
    assert_eq!(
        roomy,
        DevicePlace {
            x: 312.5,
            y: 66.5,
            width: 375.0,
            height: 667.0,
            zoom: 1.0,
        }
    );
    assert_eq!(roomy.to_page(312.5 + 10.0, 66.5 + 20.0), (10.0, 20.0));

    // Too tall: shrunk so it fits between the margins, still centred.
    let tight = place(400, 1000, 800.0, 532.0);
    assert!((tight.zoom - 0.5).abs() < 1e-9);
    assert_eq!((tight.width, tight.height), (200.0, 500.0));
    assert_eq!((tight.x, tight.y), (300.0, MARGIN));
    assert_eq!(tight.to_page(300.0 + 50.0, MARGIN + 100.0), (100.0, 200.0));
}

#[test]
fn the_label_names_the_mode() {
    assert_eq!(ViewportMode::Fill.label(), "Fill");
    assert_eq!(ViewportMode::freeform(500.0, 500.0).label(), "Freeform");
    assert_eq!(
        ViewportMode::Preset {
            id: "iphone-se",
            rotated: true
        }
        .label(),
        "iPhone SE"
    );
}
