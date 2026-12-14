# epic-rs: interface gráfica

Aprovado em 2026-12-13.

## Intenção
Usar tudo o que o terminal já faz sem digitar comandos. Suposição nossa, dita ao usuário e não corrigida:
substituir o launcher oficial por algo leve e automático, que junte as contas.

## Abordagens
- **Slint (escolhida pelo usuário, por recomendação nossa):** feita para Rust, sem navegador embutido, visual próprio.
- GTK4: madura, mas com cara de GNOME no KDE dele.
- Tauri: visual fácil, porém mais memória e mesma base do launcher oficial.

## O que o usuário decidiu
Slint, tema escuro, "segue a interface da Steam" (a organização; nada de logotipo, ícones ou imagens da Valve).

## Telas (a tela dele tem 1360x768)
- **Barra de cima:** Biblioteca, Downloads, contas, atualizar.
- **Lateral esquerda:** busca, filtro "só instalados", lista de jogos com instalados em destaque.
- **Início:** grade de capas em pé.
- **Página do jogo:** banner, botão grande (Instalar / Jogar / Atualizar / Pausar / Jogando), tamanho, conta,
  Proton, pasta, situação dos saves, verificar e reparar.
- **Rodapé:** download atual, velocidade, tempo restante, pausar.

## Regras
- Ao abrir, mostra a última lista guardada e atualiza por trás; avisa o que tem versão nova.
- Downloads em fila, um por vez, com pausa. O que foi interrompido continua de onde parou.
- Ao jogar, minimiza; volta quando o jogo fecha e os saves foram enviados. Fechar a janela com o jogo
  aberto não pode impedir o envio.
- Conflito de saves: pergunta qual usar e mostra as datas, antes de abrir o jogo.
- Itens que não são jogos (ocultos, complementos) não aparecem.
- Erros aparecem na janela em português, sem tokens nem endereços assinados.
- O terminal continua igual, usando o mesmo código.

## Fora do escopo
Loja, amigos, conquistas, mover ou desinstalar jogos.

## Por nossa conta
Estrutura do código, cores, textos, cache de capas em `~/.cache/epic-rs`.
