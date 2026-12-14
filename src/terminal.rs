//! Conversa pelo terminal.

use std::{
    io::{IsTerminal, Write},
    sync::Mutex,
    time::Instant,
};

use anyhow::{Result, bail};
use epic_rs::i18n::tr;
use epic_rs::{
    download::install::Progress,
    ui::{Question, Ui, size},
};

#[derive(Default)]
pub struct Terminal {
    /// Início, bytes já prontos no início e última atualização.
    state: Mutex<Option<(Instant, u64, Instant)>>,
}

impl Ui for Terminal {
    fn note(&self, text: &str) {
        println!("{text}");
    }

    fn warn(&self, text: &str) {
        eprintln!("⚠ {text}");
    }

    async fn choose(&self, question: Question) -> Result<usize> {
        if !std::io::stdin().is_terminal() {
            if question.can_assume {
                return Ok(question.suggested);
            }
            bail!(tr!(
                "falta escolher: {} ({})",
                question.title,
                question.options.join(", ")
            ));
        }
        menu(&question)
    }

    fn progress(&self, progress: Progress) {
        if !std::io::stderr().is_terminal() {
            return;
        }
        let now = Instant::now();
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let (start, initial, last) = state.get_or_insert((now, progress.done, now));
        let recent = *last != now && now.duration_since(*last).as_millis() < 250;
        if recent && progress.done < progress.total {
            return;
        }
        *last = now;
        let speed = progress.done.saturating_sub(*initial) as f64
            / now.duration_since(*start).as_secs_f64().max(0.001);
        let percent = progress.done as f64 * 100.0 / progress.total.max(1) as f64;
        let left = if speed > 1.0 {
            let seconds = ((progress.total - progress.done) as f64 / speed) as u64;
            tr!(
                "faltam {}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            )
        } else {
            String::new()
        };
        eprint!(
            "\r\x1b[K{percent:5.1}%  {} / {}  {}/s  {left}",
            size(progress.done),
            size(progress.total),
            size(speed as u64),
        );
    }

    fn progress_end(&self) {
        if let Ok(mut state) = self.state.lock() {
            *state = None;
        }
        if std::io::stderr().is_terminal() {
            eprintln!();
        }
    }
}

fn menu(question: &Question) -> Result<usize> {
    let options = &question.options;
    println!("{}", question.title);
    for (index, option) in options.iter().enumerate() {
        let mark = if index == question.suggested {
            "*"
        } else {
            " "
        };
        println!("{mark} {}. {option}", index + 1);
    }
    loop {
        print!(
            "{}",
            tr!("Número (Enter = {}): ", options[question.suggested])
        );
        std::io::stdout().flush()?;
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line)? == 0 {
            bail!(tr!("nada foi escolhido"));
        }
        match line.trim() {
            "" => return Ok(question.suggested),
            text => match text.parse::<usize>() {
                Ok(number) if (1..=options.len()).contains(&number) => return Ok(number - 1),
                _ => println!("{}", tr!("Digite um número de 1 a {}.", options.len())),
            },
        }
    }
}
