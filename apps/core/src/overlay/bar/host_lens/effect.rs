//! A descriptor, not a pixel shader. Windows binds this built-in affine effect
//! to a host backdrop brush; it cannot be given a capture texture or UI visual.
use windows::{
    Foundation::{IPropertyValue, PropertyValue},
    Graphics::Effects::{
        IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl,
    },
    UI::Composition::{
        CompositionBackdropBrush, CompositionEffectBrush, CompositionEffectFactory,
        CompositionEffectSourceParameter, Compositor,
    },
    Win32::{
        Foundation::{E_BOUNDS, E_INVALIDARG, E_NOTIMPL},
        Graphics::Direct2D::CLSID_D2D12DAffineTransform,
        System::WinRT::Graphics::Direct2D::*,
    },
    core::{GUID, HSTRING, Interface, PCWSTR, Result, h, implement},
};
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Affine {
    matrix: [f32; 6],
    source: IGraphicsEffectSource,
}
impl IGraphicsEffectSource_Impl for Affine_Impl {}
impl IGraphicsEffect_Impl for Affine_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok("NexRim".into())
    }
    fn SetName(&self, _: &HSTRING) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}
impl IGraphicsEffectD2D1Interop_Impl for Affine_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(CLSID_D2D12DAffineTransform)
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(1)
    }
    fn GetSource(&self, i: u32) -> Result<IGraphicsEffectSource> {
        if i == 0 {
            Ok(self.source.clone())
        } else {
            Err(E_BOUNDS.into())
        }
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(4)
    }
    fn GetProperty(&self, i: u32) -> Result<IPropertyValue> {
        // D2D1_2DAFFINETRANSFORM_PROP order: LINEAR, HARD, Matrix3x2, sharpness.
        match i {
            0 | 1 => PropertyValue::CreateUInt32(1)?,
            2 => PropertyValue::CreateSingleArray(&self.matrix)?,
            3 => PropertyValue::CreateSingle(0.)?,
            _ => return Err(E_BOUNDS.into()),
        }
        .cast()
    }
    fn GetNamedPropertyMapping(
        &self,
        _: &PCWSTR,
        _: *mut u32,
        _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> {
        Err(E_INVALIDARG.into()) // fixed descriptors; no animatable properties.
    }
}
fn descriptor(
    source: IGraphicsEffectSource,
    horizontal: bool,
    scale: f32,
    offset: f32,
) -> IGraphicsEffect {
    Affine {
        matrix: if horizontal {
            [scale, 0., 0., 1., offset, 0.]
        } else {
            [1., 0., 0., scale, 0., offset]
        },
        source,
    }
    .into()
}
pub(super) fn rim(
    c: &Compositor,
    bg: &CompositionBackdropBrush,
    horizontal: bool,
    scale: f32,
    offset: f32,
) -> Result<(CompositionEffectFactory, CompositionEffectBrush)> {
    let descriptor = descriptor(
        CompositionEffectSourceParameter::Create(h!("Backdrop"))?.cast()?,
        horizontal,
        scale,
        offset,
    );
    let factory = c.CreateEffectFactory(&descriptor)?;
    let brush = factory.CreateBrush()?;
    brush.SetSourceParameter(h!("Backdrop"), bg)?;
    Ok((factory, brush))
}

#[cfg(test)]
mod gpui_bar_lens_descriptor_tests {
    use super::*;
    #[test]
    fn windows_descriptor_has_one_compositor_input_and_the_exact_physical_affine_matrix() {
        // Exercise the real Windows COM ABI; no display capture or desktop HWND.
        std::thread::spawn(|| {
            use windows::Win32::System::WinRT::{
                RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
            };
            unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.unwrap();
            {
                let input = CompositionEffectSourceParameter::Create(h!("Backdrop")).unwrap();
                let d = descriptor(input.cast().unwrap(), false, 1.2, -2.5);
                let abi: IGraphicsEffectD2D1Interop = d.cast().unwrap();
                unsafe {
                    assert_eq!(abi.GetEffectId().unwrap(), CLSID_D2D12DAffineTransform);
                    assert_eq!(abi.GetSourceCount().unwrap(), 1);
                    assert_eq!(
                        abi.GetSource(0).unwrap(),
                        input.cast::<IGraphicsEffectSource>().unwrap()
                    );
                    assert!(abi.GetSource(1).is_err());
                    assert_eq!(abi.GetPropertyCount().unwrap(), 4);
                    let mut values = windows::core::Array::new();
                    abi.GetProperty(2)
                        .unwrap()
                        .GetSingleArray(&mut values)
                        .unwrap();
                    assert_eq!(&values[..], &[1., 0., 0., 1.2, 0., -2.5]);
                    let horizontal = descriptor(input.cast().unwrap(), true, 1.2, -2.5);
                    let abi: IGraphicsEffectD2D1Interop = horizontal.cast().unwrap();
                    abi.GetProperty(2)
                        .unwrap()
                        .GetSingleArray(&mut values)
                        .unwrap();
                    assert_eq!(&values[..], &[1.2, 0., 0., 1., -2.5, 0.]);
                }
            }
            unsafe { RoUninitialize() };
        })
        .join()
        .unwrap();
    }
}
