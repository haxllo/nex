//! A single popup with pinned navigation. The compact controls in its header
//! are links, not live switches. Use the same revision-bound press as the list.
use super::{Choice, Menu, Page, Rail, menu_model::Row, rhythm};
use super::super::center::{self, HomeRow, Tile, TILE_COUNT};
use crate::overlay::{gpui_theme::Theme, gpui_widgets::tooltip};
use crate::overlay::gpui_chrome::glyph;
use gpui::{prelude::*, *};

impl Menu {
    pub(super) fn center_header(&self, mut header: Div, page: Page, cx: &mut Context<Self>) -> Div {
        let narrow = self.band.w as i64 * 96 < self.band.dpi as i64 * 298;
        if page == Page::Home {
            return header.px(px(rhythm::INSET)).child("Control Center");
        }
        if page.overview() {
            // Peer routes share the full header rail. Keep both names
            // available at ordinary widths and the icons at narrow widths.
            for (index, icon) in ["bar-wifi.svg", "bar-bluetooth.svg"]
                .into_iter()
                .enumerate()
            {
                header = header.child(
                    self.target(index, cx)
                        .h(px(rhythm::BUTTON))
                        .gap(px(rhythm::SMALL_GAP))
                        .flex_1()
                        .min_w_0()
                        .justify_center()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(glyph(icon, 16., self.accent()))
                        .when(!narrow, |s| s.child(self.panel.rows[index].label.clone())),
                );
            }
        } else {
            header = header
                .child(
                    self.target(0, cx)
                        .h(px(rhythm::BUTTON))
                        .gap(px(rhythm::SMALL_GAP))
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.))
                        .text_color(self.accent())
                        .child(glyph("power-back.svg", 15., self.accent()))
                        .when(!narrow, |s| s.child("Controls")),
                )
                .child(div().min_w_0().flex_1().truncate().child(self.panel.title))
                .when(!self.panel.badge.is_empty(), |s| {
                    s.child(
                        div()
                            .pr(px(rhythm::INSET))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.secondary())
                            .max_w(px(100.))
                            .truncate()
                            .child(self.panel.badge),
                    )
                });
        }
        header
    }

    pub(super) fn center_row(
        &self,
        page: Page,
        i: usize,
        row: &Row,
        cx: &mut Context<Self>,
    ) -> Div {
        let ink = self.body_ink();
        let home = page == Page::Home;
        let section = self.section(row.separator);
        let (icon, chevron) = match row.choice {
            Some(Choice::Navigate(Page::Outputs)) => ("bar-sound.svg", "bar-chevron.svg"),
            Some(Choice::Navigate(Page::Home)) => ("bar-sound.svg", "controls-up.svg"),
            Some(Choice::Navigate(Page::Mixer)) => ("controls-mixer.svg", "controls-next.svg"),
            Some(Choice::Navigate(Page::Display)) => ("controls-sun.svg", "controls-next.svg"),
            _ => ("controls-output.svg", ""),
        };
        let h = if home { rhythm::DOUBLE } else { rhythm::ROW };
        let tile_h = (h - rhythm::CARD_GAP).max(16.);
        let fill = self.card_fill();
        let label = div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(row.label.clone()),
            )
            .when_some(row.meta.as_ref(), |s, meta| {
                s.child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(self.secondary())
                        .child(meta.clone()),
                )
            });
        // Keep the numeric value available even when the meter is empty.
        let percent = row.detail.strip_suffix('%').and_then(|v| v.parse::<u8>().ok());
        let item = self
            .target(i, cx)
            .h(px(tile_h))
            .when(home, |s| s.child(div().w(px(24.)).flex_none().flex().justify_center()
                .child(glyph(icon, 19., self.accent()))))
            .when(!home, |s| s.child(glyph(icon, 16., ink).flex_none()))
            .child(label)
            .when_some(percent.filter(|_| home && self.band.w * 96 >= self.band.dpi as i32 * 298), |s, n| {
                s.child(div().flex_none().w(px(38.)).h(px(3.)).rounded_full()
                    .bg(self.theme.track)
                    .child(div().h_full().w(px(0.38 * f32::from(n.min(100))))
                        .rounded_full().bg(self.accent())))
            })
            .when(!row.detail.is_empty() && !row.checked, |s| {
                s.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .justify_center()
                        .text_size(px(12.))
                        .text_color(self.secondary())
                        .child(row.detail.clone()),
                )
            })
            .when(!chevron.is_empty(), |s| {
                s.child(glyph(chevron, 13., self.secondary()).flex_none())
            })
            .when(row.checked, |s| {
                s.child(glyph("controls-check.svg", 16., self.accent()).flex_none())
            })
            .w_full()
            .rounded(px(rhythm::CARD_RADIUS))
            .bg(fill);
        section.child(
            div()
                .w_full()
                .px(px(2.))
                .h(px(h))
                .flex()
                .items_center()
                .child(item),
        )
    }
}


impl Menu {
    pub(super) fn bento(&self) -> Option<[Tile; TILE_COUNT]> {
        (self.page == Some(Page::Home)).then(|| center::home_tiles(self.band.w,self.band.h,self.band.dpi)).flatten()
    }

    fn home_theme(&self, tile: usize) -> Theme {
        self.optic.as_ref().and_then(|o|o.ink_at(tile))
            .map(|tone| Theme::for_mode(tone.mode()).optical_glass()).unwrap_or(self.theme)
    }

    /// The base face is either a verified lens, clipped Acrylic, or a real
    /// solid tile. Don't paint an opaque wash over optical Glass.
    fn shell(&self, t: Tile, theme: Theme) -> Div {
        let scale=self.band.dpi as f32/96.;
        let optical=self.optic.as_ref().and_then(|o|o.ink()).is_some();
        div().absolute().left(px(t.x as f32/scale)).top(px(t.y as f32/scale))
            .w(px(t.w as f32/scale)).h(px(t.h as f32/scale))
            .rounded(px(f32::from(t.radius))).overflow_hidden()
            .text_color(theme.text)
            .when(!optical,|d|d.bg(theme.panel_surface)
                .border(px(1./scale)).border_color(theme.border))
    }

    /// Same revision-bound pointer contract as a normal menu row. A disabled
    /// control still exists visually but cannot emit an action.
    fn home_button(&self, row: HomeRow, theme: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let i=row.index();
        let r=&self.panel.rows[i];
        let choice=r.choice;
        let hover=theme.hover_strong;
        let pressed=theme.pressed;
        let tooltip_text=if r.detail.is_empty() { r.label.clone() } else { format!("{} — {}",r.label,r.detail) };
        let content=div().id(("center-control",i)).flex().items_center().justify_center()
            .rounded_full().border_1().border_color(transparent_black())
            .when(self.selected==Some(i),|d| d.border_color(theme.focus).bg(theme.sel))
            .tooltip(tooltip(theme,tooltip_text));
        let Some(choice)=choice else { return content.opacity(0.44) };
        let revision=self.revision;
        content.cursor_pointer().hover(move|d| d.bg(hover)).active(move|d|d.bg(pressed))
            .on_mouse_down(MouseButton::Left,cx.listener(move|v,_,_,_|{
                v.pressed=(v.presented && v.revision==revision).then_some((revision,choice));
            }))
            .on_click(cx.listener(move|v,_,_,cx|{
                if v.presented && v.revision==revision && v.pressed.take()==Some((revision,choice)) {
                    v.selected=Some(i);
                    v.activate(choice,cx);
                    cx.notify();
                }
            }))
    }

    fn connectivity(&self,t:Tile,slot:usize,toggle:HomeRow,route:HomeRow,icon:&'static str,cx:&mut Context<Self>)->Div {
        let theme=self.home_theme(slot);
        let state=&self.panel.rows[toggle.index()];
        let dest=&self.panel.rows[route.index()];
        let mut quiet=theme.text; quiet.a=0.10;
        let enabled=state.checked && state.choice.is_some();
        self.shell(t,theme).flex().items_center().px(px(9.)).gap(px(7.))
            .child(self.home_button(toggle,theme,cx).size(px(34.)).flex_none()
                .bg(if enabled {theme.accent} else {quiet})
                .child(glyph(icon,19.,if enabled {theme.accent_fg} else {theme.text})))
            .child(self.home_button(route,theme,cx).flex_1().min_w_0().h_full().rounded(px(12.))
                .gap(px(3.)).justify_start()
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(1.))
                    .child(div().truncate().font_weight(FontWeight::SEMIBOLD).text_size(px(13.)).child(dest.label.clone()))
                    .child(div().truncate().text_color(theme.text_dim).text_size(px(11.)).child(dest.detail.clone())))
                .child(glyph("controls-next.svg",13.,theme.text_dim).flex_none()))
    }

    fn now_playing(&self,t:Tile,cx:&mut Context<Self>)->Div {
        let theme=self.home_theme(2);
        let song=&self.panel.rows[HomeRow::PlayPause.index()];
        let mut soft=theme.text;soft.a=0.10;
        let playing=song.detail=="Playing";
        self.shell(t,theme).flex().flex_col().justify_between().p(px(10.))
            .child(div().flex().items_center().gap(px(7.))
                .child(div().size(px(32.)).rounded(px(10.)).bg(soft).flex().items_center().justify_center()
                    .child(glyph("controls-music.svg",19.,theme.text)))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(1.))
                    .child(div().truncate().text_size(px(11.)).font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text_dim).child("Now playing"))
                    .child(div().truncate().text_size(px(12.)).child(song.detail.clone()))))
            .child(div().w_full().truncate().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD)
                .child(song.meta.clone().unwrap_or_else(||"No media session".into())))
            .child(div().flex().items_center().justify_between().gap(px(3.))
                .children([(HomeRow::Previous,"media-prev.svg"),(HomeRow::PlayPause,if playing{"media-pause.svg"}else{"media-play.svg"}),(HomeRow::Next,"media-next.svg")]
                    .into_iter().map(|(row,icon)| self.home_button(row,theme,cx)
                        .size(px(31.)).child(glyph(icon,18.,theme.text)))))
    }

    fn home_slider(&self,t:Tile,slot:usize,value_row:HomeRow,rail:Rail,
        icon:&'static str,action:HomeRow,action_icon:&'static str,detail:Option<HomeRow>,cx:&mut Context<Self>)->Div {
        let theme=self.home_theme(slot);
        let row=&self.panel.rows[value_row.index()];
        let text=row.level.map(|n|format!("{}%",self.visual_level(rail,n))).unwrap_or_else(||"Unavailable".into());
        let header=div().h(px(20.)).flex().items_center().gap(px(5.));
        let header=if rail==Rail::Output {
            header.child(self.home_button(action,theme,cx).size(px(23.)).flex_none()
                .child(glyph(action_icon,17.,theme.text)))
        }else{header.child(glyph(icon,16.,theme.text).flex_none())};
        let header=header
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(12.)).child(row.label.clone()))
            .child(div().text_size(px(11.)).text_color(theme.text_dim).child(text))
            .child(div().flex_1())
            .when_some(detail,|d,i| {
                let label=self.panel.rows[i.index()].detail.clone();
                d.child(self.home_button(i,theme,cx).min_w_0().max_w(px(145.)).h(px(24.)).px(px(5.))
                    .gap(px(5.)).child(div().truncate().text_size(px(11.)).child(label))
                    .child(glyph("controls-next.svg",12.,theme.text_dim).flex_none()))
            })
            .when(rail!=Rail::Output,|d|d.child(self.home_button(action,theme,cx).size(px(24.)).flex_none()
                .child(glyph(action_icon,16.,theme.text))));
        let shell=self.shell(t,theme).flex().flex_col().justify_center().px(px(12.)).py(px(3.))
            .child(header);
        if let Some(level)=row.level {
            let i=value_row.index();
            shell.child(div().rounded(px(8.)).border_1().border_color(transparent_black())
                .when(self.selected==Some(i),|d|d.border_color(theme.focus))
                .child(self.level_track(i,rail,level,theme,cx)))
        } else {
            let mut muted=theme.track;muted.a*=0.5;
            shell.child(div().h(px(24.)).flex().items_center()
                .child(div().w_full().h(px(4.)).rounded_full().bg(muted)))
        }
    }

    fn utility(&self,t:Tile,slot:usize,row:HomeRow,label:&'static str,icon:&'static str,cx:&mut Context<Self>)->Div {
        let theme=self.home_theme(slot);
        let r=&self.panel.rows[row.index()];
        let show_label=t.h as f32*96./self.band.dpi as f32>=60.;
        let active=r.checked && r.choice.is_some();
        let ink=if active{theme.accent}else{theme.text};
        self.shell(t,theme).child(self.home_button(row,theme,cx).size_full().flex_col().gap(px(3.))
            .child(glyph(icon,22.,ink))
            .when(show_label,|d| d.child(div().text_size(px(9.5)).text_color(theme.text_dim)
                .font_weight(FontWeight::MEDIUM).child(label))))
    }

    pub(super) fn home_bento(&self,cx:&mut Context<Self>)->Div {
        let Some(t)=self.bento() else {return div()};
        let muted=self.panel.rows[HomeRow::VolumeMute.index()].checked;
        let microphone_muted=self.panel.rows[HomeRow::Mic.index()].checked;
        let mut body=div().size_full().relative()
            .child(self.connectivity(t[0],0,HomeRow::WifiToggle,HomeRow::Wifi,"bar-wifi.svg",cx))
            .child(self.connectivity(t[1],1,HomeRow::BluetoothToggle,HomeRow::Bluetooth,"bar-bluetooth.svg",cx))
            .child(self.now_playing(t[2],cx))
            .child(self.home_slider(t[3],3,HomeRow::Volume,Rail::Output,"bar-sound.svg",HomeRow::VolumeMute,
                if muted{"bar-muted.svg"}else{"bar-sound.svg"},Some(HomeRow::Outputs),cx))
            .child(self.home_slider(t[4],4,HomeRow::Brightness,Rail::Brightness,"controls-sun.svg",HomeRow::Display,
                "settings.svg",None,cx));
        for (i,(row,label,icon)) in [
            (HomeRow::Mic,"Mic",if microphone_muted{"controls-mic-off.svg"}else{"controls-mic.svg"}),
            (HomeRow::Mixer,"Mixer","controls-mixer.svg"),
            (HomeRow::Focus,"Focus","controls-moon.svg"),
            (HomeRow::Cast,"Cast","controls-cast.svg"),
            (HomeRow::NightLight,"Night light","controls-night.svg"),
            (HomeRow::TaskView,"Task View","controls-task-view.svg"),
            (HomeRow::Dock,"Dock","controls-dock.svg"),
            (HomeRow::Settings,"Settings","settings.svg"),
        ].into_iter().enumerate() {
            body=body.child(self.utility(t[5+i],5+i,row,label,icon,cx));
        }
        body
    }
}
