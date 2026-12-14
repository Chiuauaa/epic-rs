# epic-rs: desenho

Aprovado em 2026-12-13.

## Intenção
Cliente de linha de comando, open source, da Epic Games Store para Linux (CachyOS), em Rust.
Uso pessoal, com a própria conta. Suposição não confirmada: alternativa leve ao Heroic e forma de entender o protocolo.

## Regras
- Nada copiado ou traduzido do Legendary (GPLv3). Não abrir o código dele. Tudo escrito do zero.
- Não burlar DRM nem anti-cheat.
- Uma fase só começa quando a anterior compila e passou em teste real.
- Interface gráfica só no fim.
- O login usa o client ID/secret do launcher oficial. Não é autorizado pela Epic; risco aceito pelo usuário.
- Tokens, códigos e secrets nunca aparecem em logs ou mensagens de erro.

## Fora do escopo
DLCs, saves na nuvem, overlay.

## Abordagens
- Download: gravar cada chunk direto no `.part`, com diário para retomar (escolhida), ou guardar todos
  os chunks e montar depois (mais simples, mas quase dobra o espaço em disco).
- Tamanho na biblioteca: `list` rápido e `list --sizes` com cache (escolhida), ou sempre baixar todos os
  manifests (lento), pois a API da biblioteca não informa tamanho.

## Módulos
main, cli, config, auth, api/{account,library,catalog,launcher}, manifest/{binary,json,model},
download/{plan,chunk,fetch,assemble,journal}, install, verify, launch/{proton,umu}.

## Fases
1. `account add|list|default|remove`: authorization_code e depois refresh_token (ver Múltiplas contas).
2. `list [--sizes]`: library-service paginado + catálogo, todas as contas em paralelo, cache de donos.
3. `manifest <app>`: binário e JSON para a mesma estrutura; SHA-1 conferido.
4. `install <app> --dir`: chunks em paralelo, flate2, SHA-1, retomada, gravação simultânea limitada (HDs).
5. `launch <app> [--account X] [--proton V] [--choose]`: umu-run, STORE=egs, exchange code da conta escolhida.
6. `verify`, `repair`, `update`.

Endpoints não são documentados pela Epic: confirmar cada um com chamada real na sua fase.

## Múltiplas contas (pedido em 2026-12-13)
Arquivos:
- `~/.config/epic-rs/accounts/<account_id>.json` (600) e `.lock`; `settings.json` guarda a conta padrão.
- `~/.cache/epic-rs/owners.json`: `version`, `synced_at` por conta, `games: app -> {title, owners}`.
- `~/.local/state/epic-rs/`: escolhas por jogo (conta e Proton) e jogos abertos (app, conta, processo).

Regras:
- A primeira conta adicionada vira a padrão.
- Falha ao sincronizar uma conta mantém os dados antigos dela e avisa; nunca vira "não possui".
- Um dono: usa essa conta. Mais de um: menu na primeira vez, com a conta padrão pré-selecionada.
- O Proton também é escolhido num menu na primeira vez. As duas escolhas ficam salvas por jogo;
  `--choose` reabre os menus, `--account` e `--proton` escolhem direto. Sem terminal, `--account` é obrigatório se houver dúvida.
- Nenhum dono: erro claro, não abre. Antes de abrir, confirmar a posse com a Epic, não só no cache.
- Jogo aberto com outra conta: avisar e pedir confirmação.
- Uma pasta de instalação por jogo. Prefixo por jogo e conta, para não misturar saves
  (confirmado pelo usuário em 2026-12-13).
- O log mostra a conta usada, nunca o exchange code.

## Stack
tokio, reqwest, serde, flate2, sha1, clap, anyhow, tracing.
