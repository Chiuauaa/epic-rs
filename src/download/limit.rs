//! Limite de velocidade, dividido entre todos os downloads do programa.

use std::{
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// Atraso que pode ser recuperado.
const CREDIT: Duration = Duration::from_secs(1);

pub struct Limiter {
    /// Bytes por segundo; zero é sem limite.
    rate: AtomicU64,
    /// Quando o que já foi recebido estará "pago".
    paid: Mutex<Option<Instant>>,
}

pub static SPEED: Limiter = Limiter::new();

impl Limiter {
    pub const fn new() -> Self {
        Self {
            rate: AtomicU64::new(0),
            paid: Mutex::new(None),
        }
    }

    pub fn set(&self, bytes_per_second: u64) {
        self.rate.store(bytes_per_second, Ordering::Relaxed);
        // A dívida foi calculada com o limite antigo.
        *self.paid.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Espera o tempo que `bytes` deveriam ter levado para chegar.
    pub async fn take(&self, bytes: usize) {
        let wait = self.book(bytes, Instant::now());
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }

    fn book(&self, bytes: usize, now: Instant) -> Duration {
        let rate = self.rate.load(Ordering::Relaxed);
        if rate == 0 {
            return Duration::ZERO;
        }
        let mut paid = self.paid.lock().unwrap_or_else(PoisonError::into_inner);
        // Compensa os instantes sem nada chegando, sem deixar uma pausa longa
        // virar uma rajada.
        let start = paid.map_or(now, |paid| paid.max(now.checked_sub(CREDIT).unwrap_or(now)));
        let end = start + Duration::from_secs_f64(bytes as f64 / rate as f64);
        *paid = Some(end);
        end.saturating_duration_since(now)
    }
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyone_shares_the_same_rate() {
        let limiter = Limiter::new();
        let now = Instant::now();
        assert_eq!(limiter.book(1_000_000, now), Duration::ZERO);
        limiter.set(1000);
        assert_eq!(limiter.book(500, now), Duration::from_millis(500));
        assert_eq!(limiter.book(500, now), Duration::from_secs(1));
        let later = now + Duration::from_secs(60);
        assert_eq!(limiter.book(1500, later), Duration::from_millis(500));
        limiter.set(0);
        assert_eq!(limiter.book(500, later), Duration::ZERO);
    }
}
