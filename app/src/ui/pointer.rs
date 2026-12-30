use android_activity::input::{Axis, MetaState, MotionAction, MotionEvent};
use egui::{
    Event, Modifiers, MouseWheelUnit, PointerButton, Pos2, TouchDeviceId, TouchId, TouchPhase,
    pos2, vec2,
};

const MAX_EVENTS: usize = 128;

#[derive(Default)]
pub(crate) struct Pointer {
    pressed: Option<(i32, PointerButton)>,
    touches: Vec<(TouchDeviceId, TouchId, Pos2)>,
    last: Pos2,
    events: Vec<Event>,
}

impl Pointer {
    pub fn motion(&mut self, event: &MotionEvent<'_>, scale: f32) -> bool {
        let action = event.action();
        let device_id = TouchDeviceId(event.device_id() as u64);
        match action {
            MotionAction::Scroll => {
                let Some(input) = event.pointers().next() else {
                    return false;
                };
                let delta = vec2(
                    input.axis_value(Axis::Hscroll),
                    input.axis_value(Axis::Vscroll),
                );
                if !delta.x.is_finite() || !delta.y.is_finite() {
                    return false;
                }
                self.last = pos2(input.x() / scale, input.y() / scale);
                self.push(Event::PointerMoved(self.last));
                self.push(Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta,
                    phase: TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: modifiers(event.meta_state()),
                });
                true
            }
            MotionAction::Down
            | MotionAction::PointerDown
            | MotionAction::Up
            | MotionAction::PointerUp => {
                if event.pointer_index() >= event.pointer_count() {
                    return false;
                }
                let input = event.pointer_at_index(event.pointer_index());
                let down = matches!(action, MotionAction::Down | MotionAction::PointerDown);
                let pos = pos2(input.x() / scale, input.y() / scale);
                let touch_id = TouchId(input.pointer_id() as u64);

                if down {
                    self.touches.retain(|(_, id, _)| *id != touch_id);
                    self.touches.push((device_id, touch_id, pos));
                    self.push(Event::Touch {
                        device_id,
                        id: touch_id,
                        phase: TouchPhase::Start,
                        pos,
                        force: None,
                    });
                } else {
                    self.touches.retain(|(_, id, _)| *id != touch_id);
                    self.push(Event::Touch {
                        device_id,
                        id: touch_id,
                        phase: TouchPhase::End,
                        pos,
                        force: None,
                    });
                }

                // Secondary pointers emit touch events only; primary pointer also drives egui widgets.
                if action == MotionAction::PointerDown {
                    return true;
                }
                self.last = pos;
                let button = if down {
                    let buttons = event.button_state();
                    let button = if buttons.secondary() {
                        PointerButton::Secondary
                    } else if buttons.teriary() {
                        PointerButton::Middle
                    } else {
                        PointerButton::Primary
                    };
                    self.pressed = Some((input.pointer_id(), button));
                    button
                } else {
                    let Some((id, button)) = self.pressed else {
                        return true;
                    };
                    if id != input.pointer_id() {
                        return true;
                    }
                    self.pressed = None;
                    button
                };
                self.push(Event::PointerButton {
                    pos: self.last,
                    button,
                    pressed: down,
                    modifiers: modifiers(event.meta_state()),
                });
                if !down {
                    self.push(Event::PointerGone);
                }
                true
            }
            MotionAction::Move => {
                let mut handled = false;
                for input in event.pointers() {
                    let pos = pos2(input.x() / scale, input.y() / scale);
                    let touch_id = TouchId(input.pointer_id() as u64);
                    if let Some(entry) = self.touches.iter_mut().find(|(_, id, _)| *id == touch_id)
                    {
                        entry.2 = pos;
                        self.push(Event::Touch {
                            device_id,
                            id: touch_id,
                            phase: TouchPhase::Move,
                            pos,
                            force: None,
                        });
                        handled = true;
                    }
                    if self.pressed.is_some_and(|(id, _)| input.pointer_id() == id) {
                        self.last = pos;
                        self.push(Event::PointerMoved(self.last));
                        handled = true;
                    }
                }
                if !handled && let Some(input) = event.pointers().next() {
                    self.last = pos2(input.x() / scale, input.y() / scale);
                    self.push(Event::PointerMoved(self.last));
                    handled = true;
                }
                handled
            }
            MotionAction::HoverMove => {
                let Some(input) = event.pointers().next() else {
                    return false;
                };
                self.last = pos2(input.x() / scale, input.y() / scale);
                self.push(Event::PointerMoved(self.last));
                true
            }
            MotionAction::Cancel | MotionAction::HoverExit => {
                self.cancel();
                true
            }
            _ => false,
        }
    }

    fn push(&mut self, event: Event) {
        match (&event, self.events.last()) {
            (Event::PointerMoved(_), Some(Event::PointerMoved(_))) => {
                self.events.pop();
            }
            (
                Event::Touch {
                    id,
                    phase: TouchPhase::Move,
                    ..
                },
                Some(Event::Touch {
                    id: prev_id,
                    phase: TouchPhase::Move,
                    ..
                }),
            ) if id == prev_id => {
                self.events.pop();
            }
            _ => {}
        }
        if self.events.len() == MAX_EVENTS {
            // Ignore an overlong batch and reset the egui gesture state.
            self.events.clear();
            self.touches.clear();
            self.events.push(Event::WindowFocused(false));
            self.events.push(Event::PointerGone);
        }
        self.events.push(event);
    }

    pub fn cancel(&mut self) {
        // A cancelled drag must not synthesize a click on its last widget.
        // egui treats the lost window focus as release of held inputs.
        self.pressed = None;
        let active = std::mem::take(&mut self.touches);
        for (device_id, id, pos) in active {
            self.push(Event::Touch {
                device_id,
                id,
                phase: TouchPhase::Cancel,
                pos,
                force: None,
            });
        }
        self.push(Event::WindowFocused(false));
        self.push(Event::PointerGone);
    }

    pub fn take(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }
}

fn modifiers(meta: MetaState) -> Modifiers {
    Modifiers {
        alt: meta.alt_on(),
        ctrl: meta.ctrl_on(),
        shift: meta.shift_on(),
        mac_cmd: false,
        command: meta.ctrl_on(),
    }
}
