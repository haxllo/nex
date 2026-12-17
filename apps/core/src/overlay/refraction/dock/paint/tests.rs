//! Test the GPU composition actually used by the Dock, without any
//! HWND, capture permission, or real desktop source.
use super::*;
use crate::overlay::refraction::{dock::Sheet, external::Rect, glass_ps::InkTone};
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
        };
        let picker = Sheet {
            x: 0,
            y: 0,
            w: size.0,
            h: px(130),
        };
        let src = Rect {
            l: -1200,
            t: -70,
            r: -1200 + px(800) as i32,
            b: -70 + px(560) as i32,
        };
        let pos = (src.l + px(120) as i32, src.b - size.1 as i32 - px(6) as i32);
        let geometry = Geometry::measure(size, dpi, [Some(strip), Some(picker)], pos, src).unwrap();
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
        let single = Geometry::measure(size, dpi, [Some(strip), None], pos, src).unwrap();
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
    };
    let strip = Sheet {
        x: 40,
        y: 124,
        w: 220,
        h: 56,
    };
    let d = Rect {
        l: -300,
        t: 0,
        r: 0,
        b: 180,
    };
    assert!(Geometry::measure(size, 96, [Some(strip), Some(picker)], (-300, 0), d).is_some());
    assert!(Geometry::measure(size, 96, [Some(strip), Some(picker)], (-301, 0), d).is_none());
    assert!(Geometry::measure(size, 96, [None, Some(picker)], (-300, 0), d).is_none());
    assert!(
        Geometry::measure(
            size,
            96,
            [Some(strip), Some(Sheet { h: 124, ..picker })],
            (-300, 0),
            d
        )
        .is_none()
    );
}

#[test]
fn gpui_dock_strip_lens_warp_sweeps_width_with_a_clear_center() {
    let (dev, ctx) = warp();
    for dpi in [96u32, 120, 144] {
        let px = |dip: u32| (dip * dpi + 48) / 96;
        let source_bounds = Rect { l: 0, t: 0, r: px(500) as i32, b: px(180) as i32 };
        let source = sample_fixture(&dev, (px(500), px(180)), px(98));
        let frame_count = 5;
        let cell = (px(280), px(56));
        let mut comparison = image::RgbaImage::new(cell.0 * frame_count, cell.1 * 2);
        for (frame, width) in [160, 180, 200, 220, 240].into_iter().enumerate() {
            let size = (px(width), cell.1);
            let origin = ((source_bounds.r - size.0 as i32) / 2, px(100) as i32);
            let strip = Sheet { x: 0, y: 0, w: size.0, h: size.1 };
            let geo = Geometry::measure(size, dpi, [Some(strip), None], origin, source_bounds).unwrap();
            let mut lens = Composite::new(&dev, &ctx, geo).unwrap();
            let out = surface(&dev, size).unwrap();
            let target = rtv(&dev, &out).unwrap();
            let render = |composite: &Composite| {
                composite.draw(&source).unwrap();
                composite.compose(&out, &target);
                readback(&dev, &ctx, &out, size)
            };
            let tuned = render(&lens);
            lens.looks[0].depth = 0.0;
            let flat = render(&lens);
            lens.looks[0] = classic_unfolded_look();
            let classic = render(&lens);
            let idx = |x: u32, y: u32| (y * size.0 + x) as usize;
            let center = idx(size.0 / 2, size.1 / 2);
            assert_eq!(tuned[center], flat[center], "center moved at {dpi} DPI, frame {frame}");
            assert_eq!(tuned[center][3], 255);
            assert_eq!(tuned[0], [0; 4]);
            assert!(tuned.iter().zip(&classic).all(|(a, b)| a[3] == b[3]));
            assert!((px(20)..size.0 - px(20)).any(|x| {
                (px(3)..px(13)).any(|y| tuned[idx(x, y)] != flat[idx(x, y)])
            }), "no measurable bend at {dpi} DPI, frame {frame}");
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
