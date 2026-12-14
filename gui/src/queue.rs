//! Fila de downloads, na ordem em que foram pedidos.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Install,
    Update,
    Repair,
    /// Trocar as partes opcionais.
    Parts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Waiting,
    Running,
    Paused,
    /// Parando e apagando o que foi baixado.
    Cancelling,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub app: String,
    pub title: String,
    pub job: Job,
    pub status: Status,
    /// Pedido pela pessoa para agora, fora do horário ou com um jogo aberto.
    pub forced: bool,
    /// Jogo cuja pasta muda. Dois downloads na mesma pasta esperam um ao outro.
    pub game: String,
}

#[derive(Debug, Default)]
pub struct Queue {
    entries: Vec<Entry>,
}

impl Queue {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get(&self, app: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.app == app)
    }

    /// Põe no fim da fila. Falso se o jogo já estava nela.
    pub fn add(&mut self, app: &str, title: &str, job: Job) -> bool {
        if self.get(app).is_some() {
            return false;
        }
        self.entries.push(Entry {
            app: app.to_owned(),
            title: title.to_owned(),
            job,
            status: Status::Waiting,
            forced: false,
            game: app.to_owned(),
        });
        true
    }

    /// Começa o próximo, se houver menos de `limit` em andamento. Sem `open`, só
    /// os que a pessoa mandou baixar agora.
    pub fn start_next(&mut self, limit: usize, open: bool) -> Option<Entry> {
        let busy = |entry: &&Entry| matches!(entry.status, Status::Running | Status::Cancelling);
        if self.entries.iter().filter(busy).count() >= limit.max(1) {
            return None;
        }
        let taken: Vec<String> = self
            .entries
            .iter()
            .filter(busy)
            .map(|entry| entry.game.clone())
            .collect();
        let next = self.entries.iter_mut().find(|entry| {
            entry.status == Status::Waiting
                && (open || entry.forced)
                && !taken.contains(&entry.game)
        })?;
        next.status = Status::Running;
        Some(next.clone())
    }

    pub fn set(&mut self, app: &str, status: Status) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.app == app) {
            entry.status = status;
        }
    }

    /// Diz que o download de `app` muda a pasta de `game`.
    pub fn belongs(&mut self, app: &str, game: &str) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.app == app) {
            entry.game = game.to_owned();
        }
    }

    pub fn force(&mut self, app: &str) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.app == app) {
            entry.forced = true;
        }
    }

    pub fn remove(&mut self, app: &str) {
        self.entries.retain(|entry| entry.app != app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_at_a_time_in_order() {
        let mut queue = Queue::default();
        assert!(queue.add("a", "A", Job::Install));
        assert!(queue.add("b", "B", Job::Update));
        assert!(!queue.add("a", "A", Job::Install), "clique repetido");
        assert_eq!(queue.start_next(1, true).unwrap().app, "a");
        assert_eq!(queue.start_next(1, true), None);
        queue.remove("a");
        assert_eq!(queue.start_next(1, true).unwrap().app, "b");
    }

    #[test]
    fn the_next_waits_for_a_cancellation_to_finish() {
        let mut queue = Queue::default();
        queue.add("a", "A", Job::Install);
        queue.add("b", "B", Job::Install);
        queue.start_next(1, true);
        queue.set("a", Status::Cancelling);
        assert_eq!(queue.start_next(1, true), None);
        queue.remove("a");
        assert_eq!(queue.start_next(1, true).unwrap().app, "b");
    }

    #[test]
    fn paused_and_failed_do_not_block_the_others() {
        let mut queue = Queue::default();
        for app in ["a", "b", "c"] {
            queue.add(app, app, Job::Install);
        }
        queue.start_next(1, true);
        queue.set("a", Status::Paused);
        assert_eq!(queue.start_next(1, true).unwrap().app, "b");
        queue.set("b", Status::Failed("x".into()));
        queue.set("a", Status::Waiting);
        // Volta para o lugar que tinha.
        assert_eq!(queue.start_next(1, true).unwrap().app, "a");
    }

    #[test]
    fn more_at_once_and_outside_the_allowed_hours() {
        let mut queue = Queue::default();
        for app in ["a", "b", "c"] {
            queue.add(app, app, Job::Install);
        }
        assert_eq!(queue.start_next(2, false), None);
        queue.force("b");
        assert_eq!(queue.start_next(2, false).unwrap().app, "b");
        assert_eq!(queue.start_next(2, true).unwrap().app, "a");
        assert_eq!(queue.start_next(2, true), None);
    }

    #[test]
    fn addons_of_the_same_game_take_turns() {
        let mut queue = Queue::default();
        for app in ["extra1", "extra2", "outro"] {
            queue.add(app, app, Job::Install);
        }
        queue.belongs("extra1", "jogo");
        queue.belongs("extra2", "jogo");
        assert_eq!(queue.start_next(3, true).unwrap().app, "extra1");
        assert_eq!(queue.start_next(3, true).unwrap().app, "outro");
        assert_eq!(queue.start_next(3, true), None);
    }
}
