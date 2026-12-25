//! An arrow key that is held down moves what is selected many times, as one step to undo.
//! What belongs to that step the engine says. It only has to know which key it was, when, and
//! whether it was held all the time, and that the page alone can tell.

use maktab_protocol::web::scene::{Arrow, KeyPress, SceneOp};

fn arrow(key: &str) -> Option<Arrow> {
    match key {
        "ArrowLeft" => Some(Arrow::Left),
        "ArrowRight" => Some(Arrow::Right),
        "ArrowUp" => Some(Arrow::Up),
        "ArrowDown" => Some(Arrow::Down),
        _ => None,
    }
}

/// Whether nothing happened since the last arrow key. That a key repeats the browser says
/// each time, so a release that nobody hears of, in another window, leaves nothing behind.
#[derive(Clone, Copy, Debug, Default)]
pub struct HeldKey(bool);

impl HeldKey {
    /// The edit `moves` of `key`, which went down or `repeats`. `at` is the time of the
    /// page, in milliseconds.
    pub fn press(&mut self, key: &str, repeats: bool, at: f64, moves: SceneOp) -> SceneOp {
        let Some(arrow) = arrow(key) else {
            return moves;
        };
        let held = std::mem::replace(&mut self.0, true);
        SceneOp::Press {
            key: KeyPress {
                arrow,
                repeats: repeats && held,
                at: at as u64,
            },
            moves: Box::new(moves),
        }
    }

    /// Another key goes down. Shift only makes the way longer.
    pub fn hear(&mut self, key: &str) {
        if arrow(key).is_none() && !matches!(key, "Shift" | "Control" | "Alt" | "Meta") {
            self.let_go();
        }
    }

    /// Whatever key is held, its next move is a new step.
    pub fn let_go(&mut self) {
        self.0 = false;
    }
}
