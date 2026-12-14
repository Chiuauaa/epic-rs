# Temas, controle e Big Picture

Aprovado em 14/12/2026. Ordem: temas, controle, Big Picture.

## Por quê

Deixar a pessoa dar a própria cara ao launcher, como no Hydra, e usá-lo do sofá, como o Big Picture da Steam.

## Temas

- Ajustes → Aparência: temas prontos e edição com o resultado na hora.
- Opções: cores, imagem de fundo com transparência, cantos e tamanho das capas.
- Cada tema é um arquivo JSON, que se exporta e importa. Só dados: nada nele é executado nem buscado na rede, e a
  imagem de fundo não viaja junto.
- Valor inválido ou ausente vira o padrão; texto ilegível sobre o fundo é recusado na importação.

## Controle

- Funciona no Big Picture e na janela normal.
- Na janela normal: analógico esquerdo move um ponteiro, A clica, B volta, direito rola, LB/RB trocam de aba.
  Assim todas as telas funcionam, inclusive a loja.
- Só responde com a janela em foco e sem jogo aberto.

## Big Picture

- Tela cheia, por botão, F11 ou botão central do controle.
- Início com "Continuar jogando", biblioteca em grade, página do jogo, downloads, busca com teclado na tela.
- Direcional move a seleção, que está sempre visível; o fundo acompanha o jogo selecionado.
- A abre, B volta, Y busca, menu mostra as opções. Também funciona pelo teclado.
- Loja e Ajustes usam as telas normais em tela cheia, com o ponteiro do controle.
- Usa as cores do tema. Ao fechar o jogo, volta para o Big Picture.

## Fora

CSS ou código em temas, loja de temas, login e pagamento pelo controle (são páginas da Epic), teclado físico virtual
fora da busca.

## Caminhos considerados

- **Temas em CSS, como no Hydra:** a interface é Slint, não web. Exigiria refazê-la. Descartado.
- **Arquivos .slint da pessoa:** mudaria tudo, mas quebraria a cada versão e poderia travar o programa. Descartado.
- **Tema como dados (escolhido):** menos liberdade, mas seguro de compartilhar.
- **Na janela normal, foco por direcional em vez de ponteiro:** exigiria ensinar foco a cada peça de cada tela.

## Conferência

Testes para leitura de temas e para a navegação; as telas nas três línguas, em 1280x720 e 1920x1080; e o controle de
verdade, com a pessoa.
