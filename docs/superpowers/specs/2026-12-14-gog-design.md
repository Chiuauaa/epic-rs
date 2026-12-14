# GOG

Pedido em 14/12/2026. Branch `gog`, separado dos temas e do Big Picture.

## Por quê

Juntar os jogos da GOG e da Epic na mesma biblioteca, com o mesmo botão de jogar.

## Etapas

1. Entrar com a conta, ver os jogos, baixar, atualizar, reparar e abrir.
2. Idiomas e complementos na instalação.
3. Saves na nuvem, conquistas e tempo de jogo.

Fora: amigos, multijogador do Galaxy, loja da GOG, jogos antigos só com o formato 1, versões nativas de Linux (a GOG
as oferece só como instalador; ficam para depois).

## Regras

- Nada de código de outros launchers (gogdl, lgogdownloader e Heroic são GPL). Só a documentação da comunidade e as
  respostas reais da GOG.
- A chave do Galaxy não entra no código, como a da Epic: fica em `gog-oauth.json`, na pasta de configuração.
- Nenhum passo contorna proteção: só se baixa o que a conta possui, com o token dela.
- Cada etapa só fecha depois de testada com uma conta real.

## Como a GOG funciona (conferido em 14/12/2026)

- Login em `auth.gog.com/auth`; o código vira token em `auth.gog.com/token`, que dura uma hora e se renova.
- `content-system.gog.com/products/<id>/os/windows/builds?generation=2` lista as versões, sem login.
- O endereço da versão leva a um JSON comprimido com zlib. Ele aponta um depósito por idioma, e cada depósito lista
  arquivos e pedaços. `*` é de todos os idiomas.
- Cada pedaço tem MD5 comprimido e descomprimido e vai até uns 20 MB. Arquivo com vários pedaços traz MD5 ou SHA-256.
- Os pedaços em si exigem um endereço liberado para a conta. Falta conferir, com conta, a resposta real.

## Caminho escolhido

Traduzir a versão da GOG para a estrutura que o instalador já usa: o MD5 de 128 bits ocupa o lugar do código do pedaço, e
a conferência passa a aceitar MD5 e SHA-256 além de SHA-1. Retomada, reparo, atualização e troca segura valem de graça.

Descartados: um instalador só para a GOG (duplica a parte mais delicada do programa) e usar os instaladores `.exe`
offline (exige rodar o instalador no Proton e não permite reparar nem atualizar por partes).

Os jogos da GOG entram na biblioteca com o código `gog:<número>`, que não colide com os da Epic.
