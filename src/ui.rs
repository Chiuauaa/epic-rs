//! Como as ações conversam com a pessoa, seja no terminal ou numa janela.

use anyhow::Result;

use crate::download::install::Progress;

pub struct Question {
    pub title: String,
    pub options: Vec<String>,
    pub suggested: usize,
    /// Sem ninguém para responder, vale a sugestão; se falso, é um erro.
    pub can_assume: bool,
}

pub trait Ui: Send + Sync {
    /// Informação sobre o andamento ou o resultado.
    fn note(&self, text: &str);
    /// Algo deu errado, mas a ação continua.
    fn warn(&self, text: &str);
    fn progress(&self, progress: Progress);
    /// Fim de uma sequência de `progress`.
    fn progress_end(&self) {}
    /// O jogo acabou de ser aberto (`true`) ou fechado.
    fn playing(&self, _open: bool) {}
    /// Devolve o número da opção escolhida.
    fn choose(&self, question: Question) -> impl Future<Output = Result<usize>> + Send;
}

/// Tamanho para leitura, com o sinal decimal do idioma.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    let decimals = usize::from(unit > 0);
    crate::i18n::decimal(&format!("{value:.decimals$} {}", UNITS[unit]))
}
