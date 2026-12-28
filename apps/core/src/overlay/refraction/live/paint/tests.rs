//! Test the GPU composition actually used by the Dock, without any
//! HWND, capture permission, or real desktop source.
use super::*;
use crate::overlay::refraction::{CORNER_RADIUS, external::Rect, glass_ps::InkTone, live::Sheet};
use windows::Win32::{Foundation::HMODULE, Graphics::Direct3D::*};

fn warp() -> (ID3D11Device, ID3D11DeviceContext) {
    let (mut device, mut context) = (None, None);
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE(std::ptr::null_mut()),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .unwrap();
    (device.unwrap(), context.unwrap())
}

fn sample_fixture(dev: &ID3D11Device, size: (u32, u32), split: u32) -> ID3D11Texture2D {
    let pixels: Vec<[u8; 4]> = (0..size.1)
        .flat_map(|y| {
            (0..size.0).map(move |x| {
                let checker = (((x / 12) ^ (y / 12)) & 1) as u8;
                let v = if y < split {
                    216 + checker * 22
                } else {
                    12 + checker * 23
                };
                [v, v, v, 255]
            })
        })
        .collect();
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: size.0 * 4,
        SysMemSlicePitch: 0,
    };
    let mut tex = None;
    unsafe { dev.CreateTexture2D(&descriptor(size), Some(&data), Some(&mut tex)) }.unwrap();
    tex.unwrap()
}

fn readback(
    dev: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    out: &ID3D11Texture2D,
    size: (u32, u32),
) -> Vec<[u8; 4]> {
    let data = D3D11_TEXTURE2D_DESC {
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as _,
        ..descriptor(size)
    };
    let mut dst = None;
    unsafe { dev.CreateTexture2D(&data, None, Some(&mut dst)) }.unwrap();
    let dst = dst.unwrap();
    let mut pixels = Vec::new();
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        ctx.CopyResource(&dst, out);
        ctx.Map(&dst, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .unwrap();
        for y in 0..size.1 {
            let row = mapped
                .pData
                .cast::<u8>()
                .add((y * mapped.RowPitch) as usize);
            pixels.extend_from_slice(std::slice::from_raw_parts(
                row.cast::<[u8; 4]>(),
                size.0 as usize,
            ));
        }
        ctx.Unmap(&dst, 0);
    }
    pixels
}

#[test]
fn gpui_dock_union_votes_menu_and_strip_ink_independently() {
    use crate::overlay::dock_shape::SheetShape;

    let (dev, ctx) = warp();
    let size = (600, 240);
    let bounds = Rect { l: 0, t: 0, r: 600, b: 240 };
    for strip_w in [117, 600] {
        let w = strip_w.max(163);
        let sheet = Sheet {
            x: (size.0 - w) / 2, y: 0, w, h: size.1, radius_dip: 16,
            shape: SheetShape::DockUnion { menu_w: 163, strip_w, strip_h: 56 },
        };
        let geometry = Geometry::measure(size, 96, [Some(sheet), None], (0, 0), bounds, bounds).unwrap();
        for menu_bright in [false, true] {
            let menu = if menu_bright { 255u8 } else { 0 };
            let strip = 255 - menu;
            let menu_pixel = [menu, menu, menu, 255];
            let strip_pixel = [strip, strip, strip, 255];
            let mut pixels = vec![strip_pixel; 600 * 240];
            // Keep the shoulders opposite the visible region on both rows.
            for row in pixels.chunks_exact_mut(600).take(184) {
                row[219..381].fill(menu_pixel);
            }
            for row in pixels.chunks_exact_mut(600).skip(184) {
                row.fill(menu_pixel);
                let left = (600 - strip_w as usize) / 2;
                row[left..left + strip_w as usize].fill(strip_pixel);
            }
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: pixels.as_ptr().cast(), SysMemPitch: 600 * 4, SysMemSlicePitch: 0,
            };
            let mut source = None;
            unsafe { dev.CreateTexture2D(&descriptor(size), Some(&data), Some(&mut source)) }.unwrap();
            let lens = Composite::new(&dev, &ctx, geometry).unwrap();
            let tickets = [Some(Ticket::new(0)), Some(Ticket::new(0)), None, None];
            lens.draw(&source.unwrap()).unwrap();
            lens.acknowledge(&tickets).unwrap();
            let expected_menu = if menu_bright { InkTone::Black } else { InkTone::White };
            let expected_strip = if menu_bright { InkTone::White } else { InkTone::Black };
            assert_eq!(tickets[0].as_ref().unwrap().ink(), Some(expected_strip), "strip={strip_w}");
            assert_eq!(tickets[1].as_ref().unwrap().ink(), Some(expected_menu), "strip={strip_w}");
        }
    }
}

#[test]
fn gpui_dock_expanding_menu_requalifies_ink_on_a_retained_frame() {
    use crate::overlay::dock_shape::SheetShape;

    let (dev, ctx) = warp();
    let size = (301, 240);
    let bounds = Rect { l: 0, t: 0, r: 301, b: 240 };
    let source = sample_fixture(&dev, size, 132);
    let geometry = |y| {
        let sheet = Sheet {
            x: 0, y, w: size.0, h: size.1 - y, radius_dip: 16,
            shape: SheetShape::DockUnion { menu_w: 163, strip_w: size.0, strip_h: 56 },
        };
        Geometry::measure(size, 96, [Some(sheet), None], (0, 0), bounds, bounds).unwrap()
    };
    let mut lens = Composite::new(&dev, &ctx, geometry(132)).unwrap();
    let tickets = [Some(Ticket::new(0)), Some(Ticket::new(0)), None, None];
    let strip = tickets[0].as_ref().unwrap();
    let menu = tickets[1].as_ref().unwrap();
    lens.draw(&source).unwrap();
    lens.acknowledge(&tickets).unwrap();
    assert_eq!(strip.ink(), Some(InkTone::White));
    assert_eq!(menu.ink(), Some(InkTone::White));
    assert!(!lens.menu_needs_ink());

    lens.retarget(geometry(0), 1.0).unwrap();
    assert_eq!(menu.ink(), Some(InkTone::White));
    lens.draw(&source).unwrap();
    assert!(lens.menu_needs_ink());
    lens.acknowledge(&tickets).unwrap();
    assert_eq!(menu.ink(), Some(InkTone::Black));
    assert_eq!(strip.ink(), Some(InkTone::White));
    assert!(!lens.menu_needs_ink());
}

#[test]
fn gpui_dock_menu_morph_keeps_the_strip_on_a_retained_frame() {
    use crate::overlay::dock_shape::SheetShape;

    let (dev, ctx) = warp();
    let size = (209, 240);
    let bounds = Rect { l: 0, t: 0, r: 209, b: 240 };
    let source = sample_fixture(&dev, size, 132);
    let output = surface(&dev, size).unwrap();
    let target = rtv(&dev, &output).unwrap();
    let geometry = |y| {
        let shape = if y == 184 {
            SheetShape::Rounded
        } else {
            SheetShape::DockUnion { menu_w: 163, strip_w: size.0, strip_h: 56 }
        };
        let sheet = Sheet { x: 0, y, w: size.0, h: size.1 - y, radius_dip: 16, shape };
        Geometry::measure(size, 96, [Some(sheet), None], (0, 0), bounds, bounds).unwrap()
    };
    let mut lens = Composite::new(&dev, &ctx, geometry(184)).unwrap();
    for y in [184, 88, 80, 76, 0, 8, 12, 184] {
        lens.retarget(geometry(y), 1.).unwrap();
        lens.draw(&source).unwrap();
        lens.compose(&output, &target);
        let pixels = readback(&dev, &ctx, &output, size);
        for row in 0..size.1 {
            if row == y || row == size.1 - 1 { continue; } // Antialiased rim.
            let alpha = pixels[(row * size.0 + 104) as usize][3];
            assert_eq!(alpha, if row < y { 0 } else { 255 }, "top={y} row={row}");
        }
    }
}

#[test]
fn gpui_dock_islands_warp_tracks_fractional_dpi_and_clear_gap() {
    use crate::overlay::dock_shape::{SheetShape, union_sdf_offset};
    let (dev, ctx) = warp();
    let bounds = Rect { l: 0, t: 0, r: 960, b: 640 };
    let source = sample_fixture(&dev, (960, 640), 180);
    for dpi in [96u32, 120, 144] {
        let px = |dip: u32| (dip * dpi + 48) / 96;
        let (strip_w, strip_h) = (px(191), px(48));
        let box_x = strip_w + px(6);
        for (box_w, box_h) in [(px(140), strip_h), (px(384), px(300))] {
            let size = (box_x + box_w, box_h);
            let sheet = Sheet {
                x: 0, y: 0, w: size.0, h: size.1, radius_dip: 24,
                shape: SheetShape::DockIslands { strip_x: 0, strip_w, strip_h, box_x, box_w, box_h },
            };
            let geometry = Geometry::measure(size, dpi, [Some(sheet), None], (20, 20), bounds, bounds).unwrap();
            let lens = Composite::new(&dev, &ctx, geometry).unwrap();
            let output = surface(&dev, size).unwrap();
            lens.draw(&source).unwrap();
            lens.compose(&output, &rtv(&dev, &output).unwrap());
            let pixels = readback(&dev, &ctx, &output, size);
            for (i, pixel) in pixels.iter().enumerate() {
                let (x, y) = (i as u32 % size.0, i as u32 / size.0);
                let d = union_sdf_offset(
                    x as f32 + 0.5, y as f32 + 0.5, 0., size.1 as f32, px(24) as f32,
                    strip_w as f32, strip_h as f32, box_x as f32, box_w as f32, box_h as f32,
                );
                if d.abs() > 1.0 {
                    assert_eq!(pixel[3], if d < 0. { 255 } else { 0 }, "dpi={dpi} ({x},{y})");
                }
            }
        }
    }
}

#[test]
fn gpui_dock_union_warp_matches_the_outer_contour() {
    use crate::overlay::dock_shape::{SheetShape, union_sdf};

    let (dev, ctx) = warp();
    let bounds = Rect { l: 0, t: 0, r: 640, b: 400 };
    let source = sample_fixture(&dev, (640, 400), 180);
    for strip_w in [117, 163, 209, 301] {
        let size = (strip_w.max(163), 200);
        let sheet = Sheet {
            x: 0, y: 0, w: size.0, h: size.1, radius_dip: 16,
            shape: SheetShape::DockUnion { menu_w: 163, strip_w, strip_h: 56 },
        };
        let geometry = Geometry::measure(
            size, 96, [Some(sheet), None], (100, 100), bounds, bounds,
        ).unwrap();
        let lens = Composite::new(&dev, &ctx, geometry).unwrap();
        let output = surface(&dev, size).unwrap();
        lens.draw(&source).unwrap();
        lens.compose(&output, &rtv(&dev, &output).unwrap());
        let pixels = readback(&dev, &ctx, &output, size);
        let mut preview = image::RgbaImage::new(size.0, size.1);
        for (x, y, pixel) in preview.enumerate_pixels_mut() {
            let [b, g, r, a] = pixels[(y * size.0 + x) as usize];
            let d = union_sdf(
                x as f32 + 0.5, y as f32 + 0.5, size.0 as f32, 200., 16.,
                163., strip_w as f32, 56.,
            );
            if d.abs() > 0.8 {
                assert_eq!(a, if d < 0. { 255 } else { 0 }, "strip={strip_w} ({x},{y})");
            }
            *pixel = image::Rgba([r, g, b, a]);
        }
        if let Some(dir) = std::env::var_os("NEX_TEST_DOCK_GLASS_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            preview.save(dir.join(format!("dock-union-{strip_w}.png"))).unwrap();
        }
    }
}

#[test]
fn gpui_dock_classic_warp_composes_two_rounded_faces_with_clear_gap_and_independent_ink() {
    let (dev, ctx) = warp();
    for dpi in [96u32, 120, 144] {
        let px = |dip: u32| (dip * dpi + 48) / 96;
        let size = (px(290), px(194));
        let strip = Sheet {
            x: px(40),
            y: px(138),
            w: px(210),
            h: px(56),
            radius_dip: 16,
            shape: crate::overlay::dock_shape::SheetShape::Rounded,
        };
        let picker = Sheet {
            x: 0,
            y: 0,
            w: size.0,
            h: px(130),
            radius_dip: 16,
            shape: crate::overlay::dock_shape::SheetShape::Rounded,
        };
        let src = Rect {
            l: -1200,
            t: -70,
            r: -1200 + px(800) as i32,
            b: -70 + px(560) as i32,
        };
        let pos = (src.l + px(120) as i32, src.b - size.1 as i32 - px(6) as i32);
        let geometry = Geometry::measure(size, dpi, [Some(strip), Some(picker)], pos, src, src).unwrap();
        assert_eq!(geometry.planes[0].unwrap().crop.pad, px(6));
        let source = sample_fixture(&dev, (px(800), px(560)), px(466));
        let lens = Composite::new(&dev, &ctx, geometry).unwrap();
        let output = surface(&dev, size).unwrap();
        let target = rtv(&dev, &output).unwrap();
        lens.draw(&source).unwrap();
        lens.compose(&output, &target);
        let pixels = readback(&dev, &ctx, &output, size);
        let at = |x: u32, y: u32| pixels[(y * size.0 + x) as usize];
        assert_eq!(
            lens.lenses[0].as_ref().unwrap().ink.tone(),
            Some(InkTone::White)
        );
        assert_eq!(
            lens.lenses[1].as_ref().unwrap().ink.tone(),
            Some(InkTone::Black)
        );
        assert_eq!(at(strip.x + strip.w / 2, strip.y + strip.h / 2)[3], 255);
        assert_eq!(at(picker.w / 2, picker.h / 2)[3], 255);
        assert_eq!(at(strip.x, strip.y), [0; 4]);
        assert_eq!(at(0, 0), [0; 4]);
        assert_eq!(at(strip.x - 1, size.1 - 1), [0; 4]);
        for y in picker.h..strip.y {
            for x in 0..size.0 {
                assert_eq!(at(x, y), [0; 4], "dpi={dpi} ({x},{y})");
            }
        }
        let corners = |s: Sheet| {
            (s.y..s.y + px(16))
                .any(|y| (s.x..s.x + px(16)).any(|x| (1..255).contains(&at(x, y)[3])))
        };
        assert!(corners(strip) && corners(picker));
        if let Some(dir) = std::env::var_os("NEX_TEST_DOCK_GLASS_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let image = image::RgbaImage::from_fn(size.0, size.1, |x, y| {
                let [b, g, r, a] = at(x, y);
                image::Rgba([r, g, b, a])
            });
            image
                .save(dir.join(format!("dock-composite-{dpi}.png")))
                .unwrap();
        }
        // Simulate a cancel/reopen without the picker in the same
        // allocation: output must never retain the previous picker.
        let single = Geometry::measure(size, dpi, [Some(strip), None], pos, src, src).unwrap();
        let strip_only = Composite::new(&dev, &ctx, single).unwrap();
        strip_only.draw(&source).unwrap();
        strip_only.compose(&output, &target);
        let cleared = readback(&dev, &ctx, &output, size);
        assert!(
            cleared[..(strip.y * size.0) as usize]
                .iter()
                .all(|px| *px == [0; 4])
        );
        println!(
            "Dock dpi={dpi}: two independent ink votes, clear gap, partial corner alpha, retired picker cleared"
        );
    }
}

#[test]
fn gpui_dock_classic_warp_geometry_rejects_missing_partial_or_touching_sheets() {
    let size = (300, 180);
    let picker = Sheet {
        x: 0,
        y: 0,
        w: 300,
        h: 116,
        radius_dip: 16,
        shape: crate::overlay::dock_shape::SheetShape::Rounded,
    };
    let strip = Sheet {
        x: 40,
        y: 124,
        w: 220,
        h: 56,
        radius_dip: 16,
        shape: crate::overlay::dock_shape::SheetShape::Rounded,
    };
    let d = Rect {
        l: -300,
        t: 0,
        r: 0,
        b: 180,
    };
    assert!(Geometry::measure(size, 96, [Some(strip), Some(picker)], (-300, 0), d, d).is_some());
    assert!(Geometry::measure(size, 96, [Some(strip), Some(picker)], (-301, 0), d, d).is_none());
    assert!(Geometry::measure(size, 96, [None, Some(picker)], (-300, 0), d, d).is_none());
    assert!(
        Geometry::measure(
            size,
            96,
            [Some(strip), Some(Sheet { h: 124, ..picker })],
            (-300, 0),
            d,
            d
        )
        .is_none()
    );
}

// Bright fields with a single moving edge and a fine diagonal spine make
// displacement legible without relying on a periodic checkerboard.
fn refracted_boundary_fixture(
    dev: &ID3D11Device, size: (u32, u32), scale: f32, frame: usize,
) -> ID3D11Texture2D {
    let pixels: Vec<[u8; 4]> = (0..size.1).flat_map(|y| (0..size.0).map(move |x| {
        let x = x as f32 / scale;
        let y = y as f32 / scale;
        let u = x - (219.0 + 15.0 * frame as f32);
        let v = y - 115.0;
        let petal = (u / 53.0).powi(2) + ((v - 0.28 * u) / 30.0).powi(2);
        let line = (y - (133.0 + 0.31 * (x - 250.0))).abs();
        if line < 0.9 { [210, 237, 247, 255] }
        else if petal <= 1.0 { [32, 143, 246, 255] }
        else { [183, 112, 48, 255] }
    })).collect();
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(), SysMemPitch: size.0 * 4, SysMemSlicePitch: 0,
    };
    let mut tex = None;
    unsafe { dev.CreateTexture2D(&descriptor(size), Some(&data), Some(&mut tex)) }.unwrap();
    tex.unwrap()
}

#[test]
fn gpui_dock_strip_lens_warp_sweeps_width_with_a_clear_center() {
    let (dev, ctx) = warp();
    for dpi in [96u32, 120, 144] {
        let px = |dip: u32| (dip * dpi + 48) / 96;
        let source_bounds = Rect { l: 0, t: 0, r: px(500) as i32, b: px(180) as i32 };
        let source_size = (px(500), px(180));
        let frame_count = 5;
        let cell = (px(280), px(56));
        let mut comparison = image::RgbaImage::new(cell.0 * frame_count, cell.1 * 2);
        for (frame, width) in [160, 180, 200, 220, 240].into_iter().enumerate() {
            let size = (px(width), cell.1);
            let origin = ((source_bounds.r - size.0 as i32) / 2, px(100) as i32);
            let strip = Sheet { x: 0, y: 0, w: size.0, h: size.1, radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded };
            let source = refracted_boundary_fixture(&dev, source_size, dpi as f32 / 96.0, frame);
            let geo = Geometry::measure(size, dpi, [Some(strip), None], origin, source_bounds, source_bounds).unwrap();
            let mut lens = Composite::new(&dev, &ctx, geo).unwrap();
            let out = surface(&dev, size).unwrap();
            let target = rtv(&dev, &out).unwrap();
            let render = |composite: &Composite| {
                composite.draw(&source).unwrap();
                composite.compose(&out, &target);
                readback(&dev, &ctx, &out, size)
            };
            let tuned = render(&lens);
            // The foreground and the captured field change independently.
            let ink = &lens.lenses[0].as_ref().unwrap().ink;
            let prior = ink.tone().unwrap();
            ink.set_tone(if prior == InkTone::Black { InkTone::White } else { InkTone::Black });
            assert!(render(&lens) == tuned, "palette change tinted the glass");
            ink.set_tone(prior);
            lens.looks[0].depth = 0.0;
            let flat = render(&lens);
            lens.looks[0] = Look {
                bezel: 0.32, max_bezel: 18.0, zoom: 1.0, blur: 1.5, dispersion: 0.0,
                saturate: 1.12, rim: 0.28, rim_width: 0.48, ..crate::overlay::refraction::launcher::classic_unfolded_look()
            };
            let classic = render(&lens);
            let idx = |x: u32, y: u32| (y * size.0 + x) as usize;
            let center = idx(size.0 / 2, size.1 / 2);
            assert_eq!(tuned[center], flat[center], "center moved at {dpi} DPI, frame {frame}");
            assert_eq!(tuned[center][3], 255);
            assert_eq!(tuned[0], [0; 4]);
            // Same silhouette: the Liquid look now supersamples the corner
            // coverage while the classic look keeps the one-pixel ramp, so
            // edge alpha can differ by about ten levels at curved corners.
            assert!(tuned.iter().zip(&classic).all(|(a, b)| a[3].abs_diff(b[3]) <= 32));
            assert!((px(20)..size.0 - px(20)).any(|x| {
                (px(3)..px(13)).any(|y| tuned[idx(x, y)] != flat[idx(x, y)])
            }), "no measurable bend at {dpi} DPI, frame {frame}");
            // At x=222 DIP in frame 2 the orange petal covers the top
            // shoulder and the bottom sees blue sky. The thin internal
            // reflection must exchange those colors without inverting the
            // transmitted image just inside it. Readback is BGRA.
            if frame == 2 {
                let x = px(222) - origin.0 as u32;
                let red_minus_blue = |y| {
                    let [b, _, r, _] = tuned[idx(x, y)];
                    i32::from(r) - i32::from(b)
                };
                let last = size.1 - 1;
                assert!(red_minus_blue(0) < -20, "top reflection at {dpi} DPI");
                assert!(red_minus_blue(px(3)) > 20, "top petal at {dpi} DPI");
                assert!(red_minus_blue(last) > 20, "bottom reflection at {dpi} DPI");
                assert!(red_minus_blue(last - px(3)) < -20, "bottom sky at {dpi} DPI");
            }
            let left = frame as u32 * cell.0 + (cell.0 - size.0) / 2;
            for (row, data) in [classic, tuned].into_iter().enumerate() {
                for y in 0..size.1 {
                    for x in 0..size.0 {
                        let [b, g, r, a] = data[idx(x, y)];
                        comparison.put_pixel(left + x, row as u32 * cell.1 + y, image::Rgba([r, g, b, a]));
                    }
                }
            }
        }
        if let Some(dir) = std::env::var_os("NEX_TEST_DOCK_GLASS_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            comparison.save(dir.join(format!("dock-width-frames-old-top-new-bottom-{dpi}.png"))).unwrap();
        }
    }
}

#[test]
fn gpui_dock_bubble_warp_bends_visibly_without_folding_the_corner() {
    let (dev, ctx) = warp();
    let shader = GlassPs::new(&dev, &ctx).unwrap();
    let map_shader = shader.classic_fixture_shader(true).unwrap();
    let decode = |[yh, xl, xh, yl]: [u8; 4]| {
        let v = |hi, lo| ((f32::from(u16::from_be_bytes([hi, lo])) / 65535.0) - 0.5) * 384.0;
        (v(xh, xl), v(yh, yl))
    };
    for dpi in [96u32, 120, 144] {
        let scale = dpi as f32 / 96.0;
        // Exercise both 16-DIP shell and 12-DIP dropdown contours.
        for (width, height, radius) in [
            (160u32, 56u32, CORNER_RADIUS), (180, 56, CORNER_RADIUS),
            (200, 56, CORNER_RADIUS), (220, 56, CORNER_RADIUS), (240, 56, CORNER_RADIUS),
            (760, 60, CORNER_RADIUS), (760, 520, CORNER_RADIUS),
            (308, 254, 12.), (244, 280, 12.),
        ] {
            let size = ((width * dpi + 48) / 96, (height * dpi + 48) / 96);
            let input = sample_fixture(&dev, size, size.1 / 2);
            let output = surface(&dev, size).unwrap();
            let target = rtv(&dev, &output).unwrap();
            shader.draw_classic_fixture(
                &input, size, size, size, 0, 0, radius, scale,
                &liquid_look(), &target, &map_shader,
            ).unwrap();
            shader.unbind();
            let map = readback(&dev, &ctx, &output, size);
            let at = |x, y| decode(map[(y * size.0 + x) as usize]);
            // The map carries the raw lens offset: the zoom magnification of
            // the backdrop plus the rim bend. Subtract the zoom term so these
            // probes still measure only the bend.
            let look = liquid_look();
            let zoom = 1.0 - 1.0 / look.zoom;
            let bend = |x: u32, y: u32| {
                let (u, v) = at(x, y);
                let px_ = (x as f32 + 0.5 - size.0 as f32 * 0.5) / scale;
                let py_ = (y as f32 + 0.5 - size.1 as f32 * 0.5) / scale;
                (u + px_ * zoom, v + py_ * zoom)
            };
            let (_, roll) = bend(size.0 / 2, 0);
            let (cx, cy) = bend(size.0 / 2, size.1 / 2);
            let half = 0.5 * width.min(height) as f32;
            let r_bend = radius.max(24.0).min(half);
            let shoulder = 36.0f32.min(0.72 * half).min(1.32 * r_bend);
            let (_, push) = bend(size.0 / 2, (0.88 * shoulder * scale) as u32);
            assert!((0.52..0.58).contains(&(roll / shoulder)), "bend {roll}, width {width}, dpi {dpi}");
            assert!(push < -0.045 * shoulder, "missing counter-bend {push}");
            assert!(cx.abs() < 0.01 && cy.abs() < 0.01, "center shifted");
            // The raw map reads the backdrop larger than the screen: at a
            // point clear of the rim the offset is exactly the zoom shift.
            if width == 760 && height == 520 {
                let y = size.1 / 2;
                let x = size.0 / 2 + (40.0 * scale) as u32;
                let (u, v) = at(x, y);
                let px_ = (x as f32 + 0.5 - size.0 as f32 * 0.5) / scale;
                let py_ = (y as f32 + 0.5 - size.1 as f32 * 0.5) / scale;
                assert!((u - (-px_ * zoom)).abs() < 0.05, "zoom shift {u} at {px_}");
                assert!((v - (-py_ * zoom)).abs() < 0.05, "zoom shift {v} at {py_}");
                assert!(u < -1.5, "body backdrop is magnified, not left at 1:1");
            }
            let visible = |x: u32, y: u32| {
                let h = (size.0 as f32 / (2.0 * scale), size.1 as f32 / (2.0 * scale));
                let qx = ((x as f32 + 0.5) / scale - h.0).abs() - (h.0 - radius);
                let qy = ((y as f32 + 0.5) / scale - h.1).abs() - (h.1 - radius);
                qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) <= radius - 1.5
            };
            for y in 1..size.1 - 1 {
                for x in 1..size.0 - 1 {
                    if !(visible(x, y) && visible(x + 1, y) && visible(x, y + 1)) {
                        continue;
                    }
                    let (u, v) = at(x, y);
                    let (ux, vx) = at(x + 1, y);
                    let (uy, vy) = at(x, y + 1);
                    let jacobian = (1.0 + (ux-u)*scale) * (1.0 + (vy-v)*scale)
                        - (uy-u) * (vx-v) * scale * scale;
                    // The 1.05 zoom scales the identity term by 1/zoom, which
                    // trims the corner margin a little; the map stays ordered.
                    assert!(jacobian > 0.02, "ray fold at {x},{y}, width {width}, dpi {dpi}: {jacobian}");
                }
            }
        }
    }
}

#[test]
fn gpui_control_center_classic_warp_has_four_independent_faces_and_clear_gaps() {
    let (dev,ctx)=warp();
    for dpi in [96u32,120,144] {
        let px=|dip:u32|(dip*dpi+48)/96;
        let size=(px(300),px(355));
        let sheets=crate::overlay::bar::native::test_home_sheets(size.0 as i32,size.1 as i32,dpi).unwrap();
        let source_size=(px(800),px(700));
        let bounds=Rect{l:-1000,t:-50,r:-1000+source_size.0 as i32,b:-50+source_size.1 as i32};
        let origin=(bounds.l+px(100) as i32,bounds.t+px(100) as i32);
        let geometry=Geometry::measure(size,dpi,sheets.map(Some),origin,bounds,bounds).unwrap();
        let source=sample_fixture(&dev,source_size,px(290));
        let composite=Composite::new(&dev,&ctx,geometry).unwrap();
        composite.draw(&source).unwrap();
        let output=surface(&dev,size).unwrap();
        composite.compose(&output,&rtv(&dev,&output).unwrap());
        let pixels=readback(&dev,&ctx,&output,size);
        let at=|x:u32,y:u32|pixels[(y*size.0+x) as usize];
        for sheet in sheets {
            assert_eq!(at(sheet.x+sheet.w/2,sheet.y+sheet.h/2)[3],255);
            assert_eq!(at(sheet.x,sheet.y),[0;4]);
        }
        for y in 0..size.1 { for x in 0..size.0 {
            if !sheets.iter().any(|t|x>=t.x && x<t.x+t.w && y>=t.y && y<t.y+t.h) {
                assert_eq!(at(x,y),[0;4],"gap ({x},{y}), dpi={dpi}");
            }
        }}
        assert_eq!(composite.lenses[0].as_ref().unwrap().ink.tone(),Some(InkTone::Black));
        assert_eq!(composite.lenses[3].as_ref().unwrap().ink.tone(),Some(InkTone::White));
    }
}

#[test]
fn gpui_launcher_warp_reuses_the_crop_and_samples_the_moving_sheet() {
    let (dev, ctx) = warp();
    let size = (320, 192);
    let source = sample_fixture(&dev, size, 96);
    let bounds = Rect { l: 0, t: 0, r: 320, b: 192 };
    let full = Sheet { x: 0, y: 0, w: 320, h: 192, radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded };
    let geometry = Geometry::measure(size, 96, [Some(full), None], (0, 0), bounds, bounds).unwrap();
    let mut lens = Composite::new(&dev, &ctx, geometry).unwrap();
    let output = surface(&dev, size).unwrap();
    let target = rtv(&dev, &output).unwrap();
    let mut centers = Vec::new();
    // A bright top and dark bottom distinguish true desktop registration
    // from accidentally sampling the top left of the retained crop.
    for (y, fade) in [(0, 0.), (0, 0.5), (144, 0.5), (144, 0.)] {
        let mut frame = geometry;
        frame.planes[0].as_mut().unwrap().sheet = Sheet { x: 96, y, w: 128, h: 48, radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded };
        lens.retarget(frame, fade).unwrap();
        lens.draw(&source).unwrap();
        lens.compose(&output, &target);
        let pixels = readback(&dev, &ctx, &output, size);
        let center = pixels[((y + 24) * size.0 + 160) as usize];
        assert_eq!(pixels[((y + 24) * size.0 + 95) as usize], [0; 4]);
        assert_eq!(pixels[((191 - y) * size.0 + 160) as usize], [0; 4]);
        if fade == 0. {
            assert_eq!(center, [0; 4]);
        } else {
            assert!((127..=128).contains(&center[3]));
            centers.push(center[0]);
        }
    }
    assert!(centers[0] > centers[1], "top and bottom samples: {centers:?}");
}
