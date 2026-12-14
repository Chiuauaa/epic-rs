# Fase 1 (Autenticação) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** `epic-rs login`, `status` e `logout`, com token guardado em modo 600 e renovado automaticamente.

**Architecture:** `api::account` só fala HTTP; `auth` guarda o token e decide quando renovar; `cli`/`main` ligam os dois.
A URL base é injetável para testar com servidor local.

**Tech Stack:** Rust 2024, tokio, reqwest (rustls), serde, clap, anyhow, tracing, chrono; testes com wiremock e tempfile.

**Spec:** docs/superpowers/specs/2026-12-13-epic-rs-design.md

## Global Constraints
- Nada do código do Legendary.
- Token em `~/.config/epic-rs/token.json` (respeita XDG_CONFIG_HOME), arquivo 600, pasta 700.
- Tokens, códigos e secrets nunca em logs, `Debug` ou mensagens de erro.
- Sem dependências das fases seguintes (flate2, sha1) por enquanto.

## Review Focus
- Colar o JSON inteiro, ou o código com aspas/espaços: aceitar ambos.
- Dois `epic-rs` renovando juntos: o segundo usa o token novo, sem gastar o refresh token antigo.
- Refresh token vencido ou recusado: mensagem mandando rodar `epic-rs login`.
- Queda de rede na renovação: erro claro e token salvo preservado.
- Arquivo de token com permissão frouxa ou corrompido: corrigir para 600; corrompido dá erro que manda refazer login.

### Task 1: Cliente da conta
**Files:** Create `Cargo.toml`, `src/lib.rs`, `src/api/mod.rs`, `src/api/account.rs`
**Produces:** `Token` (serde, `Debug` mascarado), `AccountClient::new(base: &str)`,
`login_with_code(&str)`, `refresh(&str)` -> `Result<Token, AccountError>`,
`verify(&str)` -> `Result<(), AccountError>`, `revoke(&str)`; `AccountError::{Rejected{status,code}, Network, Decode}`.
- [ ] Testes: formulário e Basic auth corretos; recusa vira `Rejected` com errorCode; segredo ausente de `Debug`/`Display`
- [ ] Ver falhar, implementar, ver passar, commit

### Task 2: Armazenamento e renovação
**Files:** Create `src/auth.rs`, `src/config.rs`
**Consumes:** Task 1.
**Produces:** `TokenStore::new(dir)`, `save`, `load -> Result<Option<Token>>`, `delete`;
`parse_code(&str) -> Result<String>`; `Auth::{login, access_token, logout}`.
Renova quando faltam menos de 5 min. Gravação atômica (temporário + rename) e trava em `token.lock`.
- [ ] Testes: modo 600/700, permissão frouxa corrigida, corrompido, parse_code, token válido não chama rede,
      vencido renova e salva, duas renovações simultâneas = 1 chamada, rede caída preserva arquivo, recusa pede login
- [ ] Ver falhar, implementar, ver passar, commit

### Task 3: Comandos
**Files:** Create `src/cli.rs`, `src/main.rs`, `README.md`
- [ ] `login` abre o navegador (ou só imprime com `--no-browser`) e lê o código sem eco no terminal
- [ ] `status` confirma a sessão no servidor; `--refresh` força a renovação; `logout` encerra no servidor e apaga o arquivo
- [ ] `cargo clippy --all-targets -- -D warnings`, `cargo test`, commit

### Task 4: Teste real (usuário)
- [ ] `login`, `status`, `status --refresh`, `stat -c %a` = 600. Só então fase 2.
