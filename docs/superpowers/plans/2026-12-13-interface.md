# Interface gráfica: plano

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:executing-plans. Steps use checkbox syntax.

**Goal:** janela no estilo da Steam que faz tudo o que o terminal faz.
**Architecture:** a lógica de `games`, `play` e `cloud` sai do binário para a biblioteca e fala com a pessoa por
um trait `Ui`. O terminal e a janela são duas implementações dele. A janela é outro crate do workspace, para o
terminal não carregar o Slint.
**Tech Stack:** Rust 2024, tokio, Slint 1.19 (winit + femtovg), image, rfd.
**Spec:** `docs/superpowers/specs/2026-12-13-interface-design.md`

## Global Constraints
- Tela de 1360x768; tema escuro; organização da Steam sem marcas da Valve. Textos em português.
- Um download por vez, com pausa; retomada pelo que já existe no disco.
- Nenhum token, código ou endereço assinado em erros, logs ou tela.
- Cache em `~/.cache/epic-rs`.

## Review Focus
1. Fechar a janela com jogo aberto: os saves ainda precisam ser enviados (Task 4).
2. Sem internet ao abrir: mostra a lista guardada e um aviso, sem travar (Task 2 e 4).
3. Pausar no meio da troca de versão: a troca é bloqueante e termina ou é retomada (já coberto em `tests/install.rs`).
4. Jogo sem capa, ou capa corrompida no cache: quadro com o nome, e a capa é baixada de novo (Task 3).
5. Clicar duas vezes em Instalar ou Jogar: só uma ação (Task 3).

### Task 1: lógica sem terminal
**Files:** criar `src/ui.rs`, `src/actions/{mod,games,play,cloud}.rs`, `src/terminal.rs`; apagar `src/{games,play,cloud,meter}.rs`; teste `tests/actions.rs`.
**Produces:** `trait Ui { note, warn, progress, choose(Question) -> Future<Result<usize>> }`;
`games::{install,verify,repair,update,check_updates}`, `play::{launch, owners}`, `cloud::{show,Action}`, todos com `&impl Ui`.
- [x] teste: conflito de saves pergunta; escolher PC, nuvem ou cancelar faz só aquilo
- [x] mover, rodar `cargo test`, commit

### Task 2: dados para a tela
**Files:** `src/api/catalog.rs`, `src/library.rs`, `src/config.rs`; teste `tests/library.rs`.
**Produces:** `GameEntry { tall_image, wide_image: Option<String>, hidden: bool }`, `library::{load_cached, save_cached}`.
- [x] teste: oculto, complemento e DLC ficam `hidden`; cache corrompido vale como vazio
- [x] implementar, commit

### Task 3: estado da janela
**Files:** `gui/Cargo.toml`, `gui/src/{state,queue,covers}.rs` com testes no próprio arquivo.
**Produces:** `Queue { add, next, finish, pause, resume, remove }`, `state::{filter, Button, button_for}`, `covers::Covers::load(url, w, h)`.
- [x] testes da fila (repetido, pausa, ordem), do botão e da busca sem acento; implementar; commit

### Task 4: janela
**Files:** `gui/ui/*.slint`, `gui/src/{main,app}.rs`, `gui/epic-rs.desktop`.
- [x] telas, ligações, perguntas, contas, fechamento com jogo aberto; commit

### Task 5: conferir de verdade
- [x] abrir a 1360x768, ver cada tela em imagem, instalar/pausar/retomar, medir memória; commit
