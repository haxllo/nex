//! Fixed Gaussian blur descriptor for a Windows host backdrop brush.
//! No desktop pixel data leaves the compositor.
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
        Graphics::Direct2D::CLSID_D2D1GaussianBlur,
        System::WinRT::Graphics::Direct2D::*,
    },
    core::{GUID, HSTRING, Interface, PCWSTR, Result, h, implement},
};

const FROST_DIP: f32 = 18.0;
const CLEAR_DIP: f32 = 5.6;

fn sigma(dpi: u32, clear_glass: bool) -> f32 {
    let base = if clear_glass { CLEAR_DIP } else { FROST_DIP };
    base * dpi as f32 / 96.
}
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Frost {
    sigma: f32,
    source: IGraphicsEffectSource,
}
impl IGraphicsEffectSource_Impl for Frost_Impl {}
impl IGraphicsEffect_Impl for Frost_Impl {
    fn Name(&self) -> Result<HSTRING> { Ok("NexFrost".into()) }
    fn SetName(&self, _: &HSTRING) -> Result<()> { Err(E_NOTIMPL.into()) }
}
impl IGraphicsEffectD2D1Interop_Impl for Frost_Impl {
    fn GetEffectId(&self) -> Result<GUID> { Ok(CLSID_D2D1GaussianBlur) }
    fn GetSourceCount(&self) -> Result<u32> { Ok(1) }
    fn GetSource(&self, i: u32) -> Result<IGraphicsEffectSource> {
        if i == 0 { Ok(self.source.clone()) } else { Err(E_BOUNDS.into()) }
    }
    fn GetPropertyCount(&self) -> Result<u32> { Ok(3) }
    fn GetProperty(&self, i: u32) -> Result<IPropertyValue> {
        // Standard deviation, balanced optimization, hard border extension.
        match i {
            0 => PropertyValue::CreateSingle(self.sigma)?,
            1 | 2 => PropertyValue::CreateUInt32(1)?,
            _ => return Err(E_BOUNDS.into()),
        }.cast()
    }
    fn GetNamedPropertyMapping(
        &self, _: &PCWSTR, _: *mut u32, _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> { Err(E_INVALIDARG.into()) }
}

fn descriptor(source: IGraphicsEffectSource, dpi: u32, clear_glass: bool) -> IGraphicsEffect {
    Frost { sigma: sigma(dpi, clear_glass), source }.into()
}

pub(super) fn create(
    compositor: &Compositor, input: &CompositionBackdropBrush, dpi: u32, clear_glass: bool,
) -> Result<(CompositionEffectFactory, CompositionEffectBrush)> {
    let param = CompositionEffectSourceParameter::Create(h!("Desktop"))?;
    let factory = compositor.CreateEffectFactory(&descriptor(param.cast()?, dpi, clear_glass))?;
    let brush = factory.CreateBrush()?;
    brush.SetSourceParameter(h!("Desktop"), input)?;
    Ok((factory, brush))
}

#[cfg(test)]
mod gpui_frost_tests {
    use super::*;
    #[test]
    fn native_descriptor_is_only_blur_with_one_host_input() {
        std::thread::spawn(|| {
            use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
            unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.unwrap();
            {
                let input = CompositionEffectSourceParameter::Create(h!("Desktop")).unwrap();
                let d = descriptor(input.cast().unwrap(), 144, false);
                let clear = descriptor(input.cast().unwrap(), 144, true);
                let glass: IGraphicsEffectD2D1Interop = clear.cast().unwrap();
                let amount = unsafe { glass.GetProperty(0).unwrap().GetSingle().unwrap() };
                assert!((amount - 8.4).abs() < 0.001);
                let abi: IGraphicsEffectD2D1Interop = d.cast().unwrap();
                unsafe {
                    assert_eq!(abi.GetEffectId().unwrap(), CLSID_D2D1GaussianBlur);
                    assert_eq!(abi.GetSourceCount().unwrap(), 1);
                    assert_eq!(abi.GetSource(0).unwrap(), input.cast::<IGraphicsEffectSource>().unwrap());
                    assert!(abi.GetSource(1).is_err());
                    assert_eq!(abi.GetProperty(0).unwrap().GetSingle().unwrap(), 27.);
                }
            }
            unsafe { RoUninitialize() };
        }).join().unwrap();
    }
}
