# epic-rs

Cliente não oficial da Epic Games Store, da GOG e da itch.io para Linux e Windows, com janela, modo Big Picture e
linha de comando. Em desenvolvimento.

Projeto independente da Epic Games, da GOG e da itch.io.

## Configuração do login

Para entrar em uma conta ou renovar a sessão, configure as credenciais de um cliente OAuth autorizado
para o fluxo de login da Epic. Crie `oauth.json` na pasta de configuração do epic-rs.
No Linux, o caminho padrão é `~/.config/epic-rs/oauth.json`. No Windows, é
`%APPDATA%\epic-rs\oauth.json`.

```json
{
  "client_id": "SEU_CLIENT_ID",
  "client_secret": "SEU_CLIENT_SECRET"
}
```

Substitua os valores de exemplo localmente. Guarde o arquivo na sua conta de usuário e mantenha-o
fora do repositório. No Linux, use `chmod 600 ~/.config/epic-rs/oauth.json`.

Para usar a GOG, crie do mesmo jeito um `gog-oauth.json` na mesma pasta. A itch.io não precisa de arquivo: em
**Contas**, cole uma chave criada na página da sua conta. Dá para usar só essas lojas, sem conta da Epic.

## Janela

`./install.sh` compila, instala em `~/.local/bin` e cria o atalho no menu. Também dá para rodar sem
instalar, com `cargo run --release -p epic-rs-gui`.

Ela mostra a última lista na hora e a atualiza em seguida. Os downloads entram numa fila, e
continuam de onde pararam mesmo depois de fechar. Fechar a janela deixa o programa na bandeja; em
**Ajustes** dá para mudar isso, o limite de velocidade, o horário de baixar e o início com o computador. Ao sair
com um jogo aberto, o programa só termina depois de enviar os saves.

**Entrar numa conta** abre a página da própria Epic, com todas as formas de login dela. A senha é digitada
no site da Epic; o epic-rs só recebe o código no final.

**Detectar jogos instalados** procura na pasta pessoal e nos discos montados. Os do launcher oficial aparecem
na lista e são abertos direto pelo epic-rs, com o mesmo Proton e os mesmos saves que ele usa; só a atualização
continua com ele. Outra conta ganha um ambiente separado. Pastas de jogos da Epic que ninguém gerencia passam a
ser cuidadas pelo epic-rs. No terminal: `epic-rs detect [pasta]`.

**Conteúdo adicional** (DLCs) aparece na página do jogo e é baixado, atualizado e removido à parte. No terminal,
`epic-rs install` e `uninstall` aceitam o nome do complemento.

**Conquistas** aparecem na página do jogo, com o progresso da conta escolhida, a data e quantos jogadores têm cada
uma. Com o jogo aberto pela janela, uma notificação avisa das que saírem, com até um minuto de atraso. Elas são
liberadas pelo próprio jogo; o epic-rs só lê. Os textos vêm no idioma que a Epic oferece, muitas vezes inglês.

**Plataforma e conta:** na barra lateral dá para ver só os jogos da Epic, da GOG ou da itch.io, e só os de uma
conta. No Big Picture, é o botão X (ou Tab) na biblioteca.

**Favoritos e coleções** ficam só neste computador. O tempo de jogo soma o que a Epic registrou em todas as contas
com o que foi jogado pelo epic-rs.

**Loja** tem vitrine própria: grátis da semana, mais vendidos, lançamentos, busca com gênero, preço e promoção, e uma
página para cada jogo, com fotos, descrição, requisitos, idioma, edições e complementos. Os preços são em reais. Comprar
e resgatar abre a página da Epic numa janela já conectada à conta escolhida; ao fechar, a biblioteca se atualiza.

**Amigos** mostra quem está online na Epic e o que joga, as conversas e os pedidos de amizade, sem abrir o launcher
oficial. Você só aparece conectado para os outros se ligar a opção no fim da lista.

**Partes do jogo.** Nos poucos jogos que se dividem em pacotes opcionais, como o Fortnite, o epic-rs pergunta quais
baixar. Depois dá para mudar na página do jogo ou com `epic-rs parts`.

**Componentes do Windows.** Se um jogo não abrir, o botão **Componentes** instala o que ele pede, como o Visual C++,
no ambiente dele. As correções que o `umu` tem para cada jogo da Epic e da GOG são usadas sozinhas.

**Big Picture** usa o programa inteiro pelo controle ou pelas setas: biblioteca, loja, amigos, downloads e ajustes.

**Aparência.** Em **Ajustes** dá para escolher um tema, trocar as cores e guardar os próprios temas.

## GOG e itch.io

- **GOG:** os complementos comprados vêm junto com o jogo, e as conquistas aparecem na página dele. Só os jogos no
  formato atual da GOG são baixados. Os saves na nuvem da GOG ainda não são sincronizados.
- **itch.io:** aparecem os jogos comprados ou resgatados na conta. Jogos nativos de Linux abrem sem Proton. Os
  pacotes precisam ser `.zip`, `.tar.gz` ou um executável; `.7z` e `.rar` ainda não são aceitos.

## AppImage no Linux

`./package-appimage.sh [arquivo.AppImage]` gera o AppImage x86-64 com
`appimagetool` e `rsvg-convert`. A janela de login ainda usa o WebKitGTK 4.1
e o GTK 3 do sistema. Para abrir jogos do Windows no Linux, instale o
`umu-launcher` e configure o Proton.

## Windows

`./package-windows.sh [pasta]`, rodado no Linux, gera `epic-rs-windows-x64.zip` (precisa de
`rustup target add x86_64-pc-windows-gnu`, do MinGW e do `7z`). No Windows basta extrair e abrir
`epic-rs-gui.exe`. O que muda lá:

- os jogos abrem direto, sem Proton;
- os jogos do launcher oficial são reconhecidos, mas o login dele não é aproveitado: entre pela janela;
- login e loja usam o WebView2, que já vem no Windows 11;
- os tokens são cifrados para o seu usuário do Windows, em `%APPDATA%\epic-rs`;
- o registro dos jogos, os logs e as cópias de saves ficam em `%LOCALAPPDATA%\epic-rs`.

**Saves no Windows.** Sem o Proton, todas as contas usam a mesma pasta de saves do jogo. O epic-rs anota de quem
são os que estão lá; ao abrir o jogo com outra conta, guarda esses à parte, com conferência, e traz os da conta que
vai jogar. Se algo mudou por fora, como pelo launcher oficial, ele não supõe de quem é: pergunta antes de enviar, e
guarda uma cópia antes de trocar. Só funciona nos jogos com saves na nuvem da Epic, que são os que dizem onde eles ficam.

## Linha de comando

```sh
cargo run -- account add              # conecta uma conta pelo navegador
cargo run -- list                     # lista os jogos de todas as contas
cargo run -- install <jogo> --dir <pasta>  # instala ou continua; a pasta fica lembrada
cargo run -- launch <jogo>            # abre o jogo (--choose troca a conta ou o Proton)
cargo run -- cancel <jogo>            # desiste de um download interrompido e apaga o que baixou
cargo run -- achievements <jogo>      # conquistas do jogo; aceita --account
cargo run -- parts <jogo>             # troca as partes opcionais instaladas
cargo run -- components <jogo>        # instala o Visual C++ e outros que o jogo pede
cargo run -- uninstall <jogo>         # apaga o jogo; com --saves, também os saves deste PC
cargo run -- update                   # atualiza todos os instalados (--check só mostra)
cargo run -- verify <jogo>            # confere os arquivos
cargo run -- repair <jogo>            # baixa de novo os que faltam ou mudaram
cargo run -- manifest <jogo>          # versão e tamanho de um jogo (--files lista os arquivos)
cargo run -- account list             # mostra e confere as contas (--refresh força a renovação)
cargo run -- account default <nome>   # define a conta padrão
cargo run -- account remove <nome>    # encerra a sessão e apaga o token
```

Se o launcher oficial estiver logado, a conta dele é conectada e mantida em dia sozinha a cada `list`.
Para ter várias contas, entre em cada uma no launcher e rode `list`, ou use `account add` com o
endereço aberto numa janela anônima. Só é preciso uma vez por conta. Uma conta removida só volta com
`account add` ou `account import`.

Na primeira vez que um jogo abre, o epic-rs pergunta o Proton e, se mais de uma conta o possui, a conta.
É preciso ter o `umu-launcher`. Cada conta tem os próprios saves, em `.epic-rs-prefixos`, ao lado dos
jogos. Ao abrir um jogo, os saves da nuvem da Epic são baixados se isso não puser em risco os do PC;
ao fechar, o progresso novo é enviado como mais uma versão, sem apagar as antigas. Se os dois lados
mudaram, nada é trocado: `epic-rs saves <jogo>` mostra a situação, e `--download` ou `--upload` escolhe.

No Linux, os tokens ficam em `~/.config/epic-rs/accounts/`, legíveis só pelo seu usuário.
