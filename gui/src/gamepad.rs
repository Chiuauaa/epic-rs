//! Controle: lê botões e analógicos e os entrega à janela como ações.
//!
//! Na janela normal o analógico esquerdo move um ponteiro, para alcançar todas as
//! telas; no Big Picture o direcional move a seleção.

use std::time::{Duration, Instant};

use gilrs::{Axis, Button, EventType, Gilrs, MappingSource};

/// Abaixo disto o analógico está parado; nenhum volta exatamente ao centro.
const DEAD_ZONE: f32 = 0.18;
/// Passos por segundo enquanto um analógico está inclinado.
const TICK: Duration = Duration::from_millis(16);
/// Sem nada acontecendo, só acorda para notar controles novos.
const IDLE: Duration = Duration::from_millis(500);
/// Segurar uma direção repete: primeiro espera, depois anda.
const REPEAT_AFTER: Duration = Duration::from_millis(380);
const REPEAT_EVERY: Duration = Duration::from_millis(110);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    /// Quanto andar com o ponteiro, de -1 a 1 em cada eixo; y cresce para baixo.
    Point(f32, f32),
    Scroll(f32),
    Go(Way),
    /// Apertou ou soltou o botão de confirmar.
    Accept(bool),
    Back,
    Search,
    /// Escolher a loja e a conta da biblioteca.
    Filter,
    Menu,
    /// Aba anterior (-1) ou próxima (1).
    Tab(i32),
    BigPicture,
}

/// Tira a folga do centro e deixa o começo do curso mais preciso.
fn curve(x: f32, y: f32) -> (f32, f32) {
    let size = x.hypot(y).min(1.0);
    if size < DEAD_ZONE {
        return (0.0, 0.0);
    }
    let scaled = (size - DEAD_ZONE) / (1.0 - DEAD_ZONE);
    let factor = scaled * scaled / x.hypot(y);
    (x * factor, y * factor)
}

/// Direção de um analógico bem inclinado.
fn way(x: f32, y: f32) -> Option<Way> {
    if x.abs().max(y.abs()) < 0.55 {
        return None;
    }
    Some(match (x.abs() > y.abs(), x > 0.0, y > 0.0) {
        (true, true, _) => Way::Right,
        (true, false, _) => Way::Left,
        (false, _, true) => Way::Down,
        (false, _, false) => Way::Up,
    })
}

/// Uma direção segurada, que repete sozinha.
#[derive(Default)]
struct Held(Option<(Way, Instant)>);

impl Held {
    fn update(&mut self, way: Option<Way>, now: Instant) -> Option<Way> {
        match (&mut self.0, way) {
            (Some((old, next)), Some(way)) if *old == way => {
                if now < *next {
                    return None;
                }
                *next = now + REPEAT_EVERY;
                Some(way)
            }
            (held, way) => {
                *held = way.map(|way| (way, now + REPEAT_AFTER));
                way
            }
        }
    }
}

/// O driver de controles do tipo Xbox no Linux chama o X de "norte" e o Y de
/// "oeste". A lista de controles conhecidos já corrige; sem ela, é aqui. Sony e
/// Nintendo têm drivers próprios, que dão a posição certa.
fn placed(button: Button, source: MappingSource, vendor: Option<u16>) -> Button {
    let swapped = cfg!(target_os = "linux")
        && source == MappingSource::Driver
        && !matches!(vendor, Some(0x054c | 0x057e));
    match button {
        Button::North if swapped => Button::West,
        Button::West if swapped => Button::North,
        button => button,
    }
}

fn pressed(button: Button) -> Option<Action> {
    Some(match button {
        Button::South => Action::Accept(true),
        Button::East => Action::Back,
        Button::North => Action::Search,
        Button::West => Action::Filter,
        Button::Start => Action::Menu,
        Button::LeftTrigger => Action::Tab(-1),
        Button::RightTrigger => Action::Tab(1),
        Button::Mode => Action::BigPicture,
        _ => return None,
    })
}

/// Lê os controles até o programa acabar. Sem suporte a controles, não faz nada.
pub fn listen(act: impl Fn(Action) + Send + 'static) {
    std::thread::spawn(move || {
        let Ok(mut pads) = Gilrs::new() else { return };
        let mut held = Held::default();
        let mut active = false;
        loop {
            let event = pads.next_event_blocking(Some(if active { TICK } else { IDLE }));
            if let Some(event) = event {
                match event.event {
                    EventType::ButtonPressed(button, _) => {
                        let pad = pads.gamepad(event.id);
                        let button = placed(button, pad.mapping_source(), pad.vendor_id());
                        if let Some(action) = pressed(button) {
                            act(action);
                        }
                    }
                    EventType::ButtonReleased(Button::South, _) | EventType::Disconnected => {
                        act(Action::Accept(false));
                    }
                    _ => {}
                }
            }
            active = false;
            for (_, pad) in pads.gamepads() {
                let down = |button| f32::from(u8::from(pad.is_pressed(button)));
                let cross = (
                    down(Button::DPadRight) - down(Button::DPadLeft),
                    down(Button::DPadDown) - down(Button::DPadUp),
                );
                // No controle, y cresce para cima.
                let left = (pad.value(Axis::LeftStickX), -pad.value(Axis::LeftStickY));
                let right = curve(0.0, -pad.value(Axis::RightStickY)).1;
                let toward = way(cross.0, cross.1).or_else(|| way(left.0, left.1));
                let pointer = curve(left.0, left.1);
                let moving = pointer != (0.0, 0.0);
                if !(moving || right != 0.0 || toward.is_some()) {
                    continue;
                }
                active = true;
                if let Some(way) = held.update(toward, Instant::now()) {
                    act(Action::Go(way));
                }
                if moving {
                    act(Action::Point(pointer.0, pointer.1));
                }
                if right != 0.0 {
                    act(Action::Scroll(right));
                }
                // Um controle por vez comanda.
                break;
            }
            if !active {
                held.update(None, Instant::now());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resting_stick_does_nothing() {
        assert_eq!(curve(0.1, -0.1), (0.0, 0.0));
        assert_eq!(way(0.3, 0.3), None);
        let (x, y) = curve(1.0, 0.0);
        assert!((x - 1.0).abs() < 0.001 && y == 0.0);
        // Na diagonal não anda mais rápido.
        let (x, y) = curve(1.0, 1.0);
        assert!(x.hypot(y) <= 1.001);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn search_is_the_button_marked_y() {
        let action = |button, source, vendor| pressed(placed(button, source, Some(vendor)));
        // Um 8BitDo fora da lista: o Y chega como "oeste".
        let (driver, list) = (MappingSource::Driver, MappingSource::SdlMappings);
        assert_eq!(action(Button::West, driver, 0x2dc8), Some(Action::Search));
        assert_eq!(action(Button::North, driver, 0x2dc8), Some(Action::Filter));
        assert_eq!(action(Button::North, list, 0x2dc8), Some(Action::Search));
        assert_eq!(action(Button::North, driver, 0x054c), Some(Action::Search));
    }

    #[test]
    fn the_stronger_axis_decides_the_way() {
        assert_eq!(way(0.9, 0.2), Some(Way::Right));
        assert_eq!(way(-0.9, 0.2), Some(Way::Left));
        assert_eq!(way(0.2, 0.9), Some(Way::Down));
        assert_eq!(way(0.2, -0.9), Some(Way::Up));
    }

    #[test]
    fn holding_a_way_waits_and_then_repeats() {
        let (mut held, start) = (Held::default(), Instant::now());
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(held.update(Some(Way::Down), at(0)), Some(Way::Down));
        assert_eq!(held.update(Some(Way::Down), at(200)), None);
        assert_eq!(held.update(Some(Way::Down), at(390)), Some(Way::Down));
        assert_eq!(held.update(Some(Way::Down), at(450)), None);
        assert_eq!(held.update(Some(Way::Up), at(460)), Some(Way::Up));
        assert_eq!(held.update(None, at(470)), None);
        assert_eq!(held.update(Some(Way::Up), at(480)), Some(Way::Up));
    }
}
