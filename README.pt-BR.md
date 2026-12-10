# All Internet Download Manager (AIDM)

[English](README.md)

Gerenciador de downloads livre e de código aberto, escrito em Rust, para Windows, Linux e macOS. Acelera downloads com várias conexões e segmentação dinâmica, retoma depois de falhas sem corromper o arquivo e se conecta ao Chrome, Edge, Brave e Firefox por uma extensão própria.

> **Situação do projeto: inicial, antes da primeira versão.** Nenhuma release foi publicada ainda. Veja [O que foi testado](#o-que-foi-testado) antes de depender dele.

## Funcionalidades

- **Downloads rápidos e seguros:** até 32 conexões por arquivo com segmentação dinâmica; HTTP/1.1, HTTP/2 e HTTP/3 (automático ou forçado); retomada confiável (`206` e `Content-Range` são validados antes de usar um segmento); conferência opcional de SHA-256; nunca sobrescreve um arquivo existente.
- **Filas e agenda:** filas com agenda, limites de velocidade (geral, por fila e por download), cotas de tráfego, regras por servidor, categorias por tipo de arquivo, histórico e grupos de downloads feitos juntos.
- **Aplicativo (`aidm`, Tauri 2):** lista ou grade com prévias, painel de detalhes com progresso por segmento, menu da bandeja com os 10 downloads mais recentes, notificações, detecção de links copiados, início com o sistema e exportação e importação das configurações (sem senhas).
- **Extensão do navegador (Manifest V3):** captura os downloads do navegador, detecta mídias na página, põe o botão "Baixar este vídeo" sobre os players, tem "Baixar tudo" para os links de uma aba e uma galeria de imagens ("Imagens desta página") com filtros de tamanho e tipo.
- **Mídia em streaming:** HLS e DASH sem DRM, com legendas, gravação ao vivo e retomada. HLS com AES-128 (chave entregue pelo próprio fluxo) é aceito.
- **Vídeos de páginas:** YouTube e outros sites pelo [yt-dlp](https://github.com/yt-dlp/yt-dlp), com escolha de qualidade, modo Vídeo ou Áudio, playlists e formato final (MP4, MKV, M4A, MP3, Opus). Links do Spotify são procurados no YouTube usando só metadados públicos; o áudio do Spotify nunca é baixado.
- **Proxy e certificados:** proxy do sistema, conexão direta ou proxy manual HTTP, HTTPS e SOCKS5, certificados raiz extras e User-Agent configurável.
- **Linha de comando (`aidm-cli`):** o motor de download sem a interface.
- **Privacidade:** sem telemetria e sem conta. Senhas ficam no cofre do sistema operacional; cookies, senhas e tokens nunca vão para os logs.
- **Idiomas:** o aplicativo e a extensão estão em inglês e português do Brasil. O aplicativo segue o idioma do sistema ou o escolhido em Configurações, Geral; a extensão segue o idioma do navegador.

O AIDM não contorna DRM. Conteúdo protegido (Netflix, áudio do Spotify, Deezer, Apple Music, Tidal e parecidos) é recusado.

## O que foi testado

Situação honesta em dezembro de 2026:

| Área | Situação |
|---|---|
| Windows | Instalador NSIS gerado, instalado, usado (adicionar, pausar, retomar, remover, bandeja, segunda instância) e desinstalado. |
| Linux | `.deb` gerado no Debian 12, instalado e aberto no Ubuntu; os testes Rust passam, menos alguns testes de integração de mídia que são instáveis. O uso de ponta a ponta e o AppImage não foram testados. |
| macOS | Nunca compilado nem testado. O `.dmg` da release vem do CI e não é assinado. |
| Extensão | Testes unitários passam e ela foi carregada no Edge. Chrome, Firefox e o fluxo completo do navegador ao arquivo não foram testados por inteiro. |
| Junção de mídia | Testada com um ffmpeg falso; o caminho com o ffmpeg real não roda no CI. |
| Páginas pelo yt-dlp | Testadas à mão no Windows (vídeo único, playlists, links do Spotify). |


## Instalação

Baixe os arquivos na página de [Releases](https://github.com/OpenCode-Initiative/All-Internet-Download-Manager/releases) e confira-os com o `SHA256SUMS.txt`. Os instaladores ainda não são assinados.

### Windows

Execute `AIDM-<versão>-windows-x86_64-setup.exe`. Ele instala para o usuário atual (sem precisar de administrador) e registra a ponte com o navegador para esse usuário; a desinstalação remove o registro. O SmartScreen pode avisar porque o instalador não é assinado: escolha "Mais informações" e "Executar assim mesmo".

### Linux

**Debian, Ubuntu e derivados (`.deb`):**

```sh
sudo apt install ./AIDM-<versão>-linux-amd64.deb
```

O pacote registra a ponte com o navegador para todos os usuários (Chrome, Edge, Brave, Chromium e Firefox instalados por pacote `.deb`). Navegadores Snap ou Flatpak, como o Firefox padrão do Ubuntu, não leem as pastas do sistema: neles, rode `aidm-native-host install` uma vez por usuário. O pacote põe `ffmpeg`, `yt-dlp` e `deno` em `/usr/bin` e conflita com pacotes da distribuição que usem os mesmos nomes.

**AppImage:** torne o arquivo executável (`chmod +x AIDM-<versão>-linux-x86_64.AppImage`) e execute. Ainda não testado.

### macOS

Abra `AIDM-<versão>-macos-arm64.dmg` (Apple Silicon) ou `...-macos-x86_64.dmg` (Intel) e arraste o app para Aplicativos. O app não é assinado: na primeira vez, clique com o botão direito e escolha "Abrir". O ffmpeg não vem junto no macOS; instale com `brew install ffmpeg`. Para ligar o navegador, rode `aidm-native-host install` (ele fica dentro do pacote do app, ao lado do executável `aidm`). Ainda não testado.

### Extensão do navegador

A extensão ainda não está nas lojas. Baixe `AIDM-<versão>-extension-chromium.zip` ou `AIDM-<versão>-extension-firefox.zip` na release e descompacte.

- **Chrome, Edge, Brave e outros Chromium (123 ou mais recente):** abra `chrome://extensions` (ou `edge://extensions`), ligue o "Modo do desenvolvedor", clique em "Carregar sem compactação" e escolha a pasta descompactada. Mantenha a pasta: o navegador carrega a extensão dali.
- **Firefox (140 ou mais recente):** abra `about:debugging#/runtime/this-firefox`, clique em "Carregar extensão temporária" e escolha o `manifest.json` da pasta descompactada. O Firefox remove extensões temporárias ao fechar, até a extensão ser publicada e assinada.

A extensão fala com o aplicativo por Native Messaging (host `com.aidm.host`). Os instaladores fazem o registro; para conferir, use `aidm-native-host status` (no Linux, `--system` mostra o registro do `.deb`).

## Uso

- **Aplicativo:** `aidm` abre a janela principal; `aidm --hidden` inicia na bandeja. Uma segunda execução só mostra a janela da primeira. Fechar ou minimizar esconde o app na bandeja (configurável em Configurações, Geral).
- **Adicionar:** cole um ou mais links em "Adicionar". Uma pasta relativa (como `Filmes/2026`) fica dentro da pasta padrão ou da pasta da categoria; `..` é recusado.
- **Grupos:** downloads feitos juntos (galeria de imagens, "Baixar tudo", uma playlist ou vários links) aparecem como um grupo recolhido, com barra de progresso combinada e "Tentar de novo as falhas".
- **Vídeos:** "Baixar este vídeo" sobre o player (ou "Ver qualidades" no popup) abre um painel no próprio navegador com Vídeo ou Áudio, qualidade, formato final e subpasta opcional, e envia a escolha ao app sem abrir a janela dele. Nas opções da extensão, "Baixar direto" pula o painel e envia a melhor qualidade com o formato final padrão do app. "Abrir no aplicativo" fica como link secundário para o diálogo "Adicionar".

Os detalhes de cada tela estão na [Referência detalhada](#referência-detalhada), mais abaixo.

### Linha de comando

```sh
aidm-cli https://exemplo.com/arquivo.zip
aidm-cli https://exemplo.com/arquivo.zip -d downloads -o nome.zip -c 8 -l 2M
aidm-cli https://exemplo.com/arquivo.zip --protocol http3
```

| Opção | Efeito |
|---|---|
| `-d`, `--dir` | Pasta de destino |
| `-o`, `--name` | Nome do arquivo |
| `-c`, `--connections` | Conexões, de 1 a 32 (padrão 8) |
| `-p`, `--protocol` | `auto`, `http1`, `http2` ou `http3` |
| `-l`, `--limit` | Limite por segundo, como `500K` ou `2M` |
| `--proxy` | Proxy http, https ou socks5 |
| `-H`, `--header` | Cabeçalho adicional, pode ser repetido |
| `-u`, `--user` | Usuário. A senha vem de `AIDM_PASSWORD` ou é pedida no terminal |
| `--sha256` | Confere o arquivo ao final |
| `--ca-cert` | Certificados raiz adicionais, em PEM |
| `--retries` | Tentativas seguidas sem progresso (padrão 5) |
| `--restart` | Ignora o progresso salvo |
| `--temp-dir` | Pasta para os dados parciais até o fim (padrão: junto do destino) |

Para retomar, repita o mesmo comando na mesma pasta (e com o mesmo `--temp-dir`, se usou). Isso funciona se o servidor aceitar `Range` e o arquivo não tiver mudado. Os arquivos `.aidmpart` e `.aidmpart.json` guardam o progresso: não os apague. Com `--temp-dir`, eles ficam numa pasta oculta `.aidm-<código>` dentro dela, e o destino só recebe o arquivo pronto. A CLI ainda não expõe filas nem HLS e DASH.

## Como compilar

Requisitos:

- Rust estável (1.89 ou mais recente).
- No Linux, as bibliotecas do Tauri. No Debian ou Ubuntu: `sudo apt install build-essential pkg-config libssl-dev libdbus-1-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev` (ou `bash ci/linux-deps.sh`).
- Para a extensão: [bun](https://bun.sh) 1.4 ou mais recente (o projeto não usa Node nem npm).
- Para os instaladores: `cargo install tauri-cli --version "^2" --locked`.

```sh
cargo build --release          # aidm, aidm-cli e aidm-native-host em target/release
make dev                       # abre o aplicativo em modo de desenvolvimento
make extension                 # checa, testa e gera a extensão em dist/extension
```

Se você define a variável `RUSTFLAGS`, inclua nela `--cfg reqwest_unstable` (exigido pelo HTTP/3; sem a variável, o `.cargo/config.toml` cuida disso).

Instaladores (saem em `dist/`):

- Windows: `pwsh scripts/bundle.ps1 --bundles nsis` (ou `make build:win`).
- Linux: `sh scripts/bundle.sh --bundles deb,appimage`, ou `make build:deb` para gerar o `.deb` num container Debian 12 com Podman.
- macOS: `sh scripts/bundle.sh --bundles dmg`.

Os scripts compilam o `aidm-native-host` e baixam yt-dlp, ffmpeg (build LGPL) e Deno com `scripts/fetch-tools.*`, conferindo cada arquivo pelo SHA-256 publicado.

Na pasta `extension/`, `bun run build chromium` (ou `firefox`) gera só um alvo. Pela raiz, `make build:ext:chrome` e `make build:ext:firefox` checam, testam e geram um navegador em `dist/extension/<alvo>`.

## Estrutura

| Pasta | Conteúdo |
|---|---|
| `crates/core` | Motor: segmentação, retomada, HTTP/1.1, HTTP/2 e HTTP/3 |
| `crates/cli` | `aidm-cli` |
| `crates/storage` | SQLite, filas, agenda, cotas, regras, histórico e cofre de senhas |
| `crates/media` | HLS, DASH, ffmpeg, yt-dlp e busca de faixas do Spotify |
| `crates/ipc` | Canal local entre a ponte do navegador e o aplicativo |
| `crates/native-host` | `aidm-native-host`, a ponte de Native Messaging e o seu registro |
| `app/` | Aplicativo Tauri 2 (`aidm`), interface em JavaScript puro |
| `extension/` | Extensão MV3 em TypeScript, para Chromium e Firefox |

Mais: [ARCHITECTURE.md](ARCHITECTURE.md) (como as partes se encaixam e as decisões técnicas), [AGENTS.md](AGENTS.md) (regras para quem contribui e para agentes de I.A.) e [GOVERNANCE.md](GOVERNANCE.md).

## Como contribuir

Veja o [CONTRIBUTING.md](CONTRIBUTING.md) (em inglês). Pull requests vão para a `main` com [Conventional Commits](https://www.conventionalcommits.org); o CI roda em todo pull request e cada merge publica uma release automaticamente. Problemas de segurança: veja o [SECURITY.md](SECURITY.md).

## Marcas

YouTube, Spotify e outros nomes de sites e serviços citados aqui são marcas dos seus donos. O AIDM é um projeto independente, sem vínculo ou endosso de nenhum deles.

## Licença

O AIDM é distribuído sob a [Licença Apache 2.0](LICENSE). Os instaladores também incluem o ffmpeg (LGPL), o yt-dlp (Unlicense) e o Deno (MIT), que mantêm as próprias licenças: veja o [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Referência detalhada

### Aplicativo

Por padrão, fechar ou minimizar a janela esconde o app na bandeja (as duas opções ficam em Configurações, Geral). O menu do ícone da bandeja mostra os 10 downloads mais recentes, um por linha, com nome, estado (tamanho, percentual, "Na fila", "Falhou") e uma miniatura pequena (desligável em Configurações, Geral); clicar abre o arquivo concluído ou mostra o app com o item selecionado, e "Ver todos..." abre o app. No Linux o menu abre com qualquer clique; no Windows e no macOS, com o botão direito.

A aba "Proxy e certificados" escolhe entre usar o proxy do sistema, nunca usar proxy (conexão direta, que também permite HTTP/3) ou um proxy manual, recebe certificados raiz extras em PEM e escolhe o User-Agent (padrão `AIDM/<versão>`, um navegador comum ou "Outro..." com texto livre).

No diálogo Adicionar, uma pasta sem caminho completo (por exemplo `Trilhas\Filmes`) fica dentro da pasta padrão ou da pasta da categoria; começando com `\`, `/` ou uma unidade (`C:\`), vale o caminho informado. Barras são convertidas para as do sistema e `..` é recusado. Conexões por download é um seletor (1, 2, 4, 6, ... 32).

As colunas da lista mudam de largura arrastando a borda do cabeçalho, e o botão direito no cabeçalho escolhe quais aparecem (Tipo, Pasta e Endereço começam ocultas); a escolha fica salva. Os botões Lista | Blocos trocam a lista por uma grade de cartões com prévia (miniatura da imagem, quadro do vídeo ou capa do áudio, geradas com o ffmpeg e guardadas em cache), em três tamanhos (P, M, G); a escolha também fica salva. Clique com o botão direito em um download para abrir, abrir o local, mover o arquivo, trocar de fila, remover ou ver propriedades.

Downloads feitos juntos (galeria de imagens, "Arquivos e links", playlist ou vários endereços no Adicionar) aparecem como um grupo recolhido: a seta abre a lista, e a linha mostra quantidade, tamanho somado e uma barra com um pedaço por item (azul concluído, cinza na fila, vermelho onde falhou), com `concluídos/total`. Clicar no grupo seleciona todos os itens dele, e o menu do grupo tem "Tentar de novo as falhas". No modo Blocos o grupo é um cartão (prévia do primeiro item, contagem, tamanho somado e a mesma barra), que a seta ou o duplo clique expande; ali as setas do teclado andam pela grade (para cima e para baixo, uma linha) e Shift estende a seleção.

Em Configurações, "Exportar..." salva as configurações num arquivo JSON (geral, proxy e certificados, preferências, filas, categorias, regras por servidor e cotas, sem senhas nem tokens) e "Importar..." as traz de outra máquina: mostra um resumo, pede confirmação, substitui as gerais e mescla o resto sem apagar nada.

Durante o download, os dados parciais ficam numa pasta oculta `.aidm-<código>` exclusiva de cada download, e o arquivo só aparece no destino quando está completo. Em Configurações, Geral, "Arquivos temporários durante o download" escolhe onde fica essa pasta: junto do destino (padrão) ou numa pasta fixa, que precisa existir e aceitar gravação. Com a pasta fixa em outro disco, o arquivo é copiado no final (estado "Movendo…"), depois de conferir o espaço livre, e nunca sobrescreve um arquivo existente. Mudar a opção só vale para downloads que ainda não baixaram nada: os começados terminam na pasta em que começaram. Se a pasta fixa sumir (disco removido), os novos downloads voltam para junto do destino. Ela vai junto ao exportar as configurações; ao importar numa máquina onde não existe, fica o padrão, com aviso.

### Instaladores e registro do host

O script de instalador compila o `aidm-native-host` e o coloca ao lado do `aidm`. No Windows, o instalador registra o host para o usuário atual e o desinstalador remove o registro. O `.deb` registra o host para todos os usuários nas pastas do sistema (`/etc/opt/chrome`, `/etc/opt/edge`, `/etc/chromium` e `/usr/lib/mozilla`, com `aidm-native-host install --system`) e apaga esse registro ao ser removido. Navegadores Snap ou Flatpak não leem essas pastas: neles, e no AppImage e no macOS, cada usuário roda `aidm-native-host install` uma vez. `aidm-native-host status --system` mostra o registro do sistema, e `aidm-native-host uninstall` remove o registro do usuário.

### Vídeos do YouTube e de sites parecidos

Esses sites montam o vídeo por partes (MSE), sem um endereço que possa ser baixado direto. Para eles, o aplicativo usa o [yt-dlp](https://github.com/yt-dlp/yt-dlp), que vem no instalador junto com o ffmpeg (build LGPL) e o [Deno](https://deno.com) (o yt-dlp o usa no YouTube). O `scripts/fetch-tools.*` os baixa das versões mais recentes, confere o SHA-256 publicado e os põe em `app/binaries`. Os scripts de instalador o chamam sozinhos. Sem eles, o app procura no PATH, no WinGet, no Scoop, no Chocolatey e no pip. Configurações não pede mais os caminhos: o app usa os que traz e limpa caminhos salvos por versões antigas.

O botão "Baixar este vídeo" sobre o player, e "Ver qualidades" no popup da extensão, listam as qualidades. A lista é buscada antes do clique (quando o vídeo começa, quando a página abre com ele tocando e quando o botão aparece) e fica guardada por 30 minutos. Quando o player usa um arquivo direto (como `stream.mkv`), o botão mostra a única qualidade, a original, com o tamanho, e o arquivo recebe o nome do título da aba (também quando o endereço termina em barra, como `video.mp4/`). Sem nome dado, o app não usa o nome de um script do servidor (como `remote_control.php`) depois de um redirecionamento: fica com o nome do endereço pedido e acerta a extensão pelo tipo do conteúdo. Cada qualidade mostra o recipiente esperado como uma etiqueta colorida (MP4, MKV, M4A...).

No diálogo "Adicionar" do app (vídeo único e playlist), uma alternância Vídeo | Áudio separa as qualidades: começa em Vídeo, e em Áudio nos sites de música (YouTube Music, SoundCloud, Bandcamp, Mixcloud, Audiomack e outros) ou quando a página não tem vídeo. Um link de vídeo do YouTube com `list=` abre a playlist inteira (menos os mixes automáticos), com a opção de baixar só aquele vídeo, e o rodapé da playlist mostra os selecionados, o tamanho aproximado (duração vezes uma taxa típica da qualidade e do formato final, sem consultar cada vídeo) e a duração somada.

Deezer, Apple Music e Tidal usam DRM e não são baixados. O Spotify também usa DRM, então o áudio dele nunca é baixado: com um link de faixa, álbum ou playlist do Spotify, o app lê da página pública de incorporação o título, os artistas e a duração de cada faixa, procura cada uma no YouTube pelo yt-dlp e escolhe o vídeo com a duração mais próxima (versões ao vivo, cover, remix, sped up e parecidas perdem pontos). A lista aparece como uma playlist comum; passar o mouse numa faixa mostra o vídeo escolhido, e as faixas sem correspondência são listadas à parte. O arquivo recebe o nome "Artista - Título" e, em áudio, essas tags (com capa em M4A e MP3). Limites: a qualidade é a do YouTube, a escolha pode errar, a página do Spotify não é uma API oficial e pode mudar, e uma playlist traz no máximo umas 100 faixas.

O formato final também pode ser escolhido ali: vídeo em Automático, MP4 ou MKV (só troca o recipiente, sem recodificar) e somente áudio em Original, M4A, MP3 ou Opus (MP3 converte). Os padrões ficam em Configurações, Geral (vídeo MP4 e áudio original), e valem também para os downloads vindos da extensão.

As opções da extensão têm "Ao clicar em Baixar num vídeo": **Mostrar as opções antes** (padrão) ou **Baixar direto, na melhor qualidade**. Com a primeira, o botão sobre o player e o "Ver qualidades" do popup abrem um painel no próprio navegador com Vídeo | Áudio, qualidade, formato final (Automático, MP4 ou MKV no vídeo; Original, M4A, MP3 ou Opus no áudio) e uma subpasta opcional dentro da pasta de destino (relativa, até 3 níveis); "Baixar" envia tudo ao app, que põe na fila sem abrir a janela. Com a segunda, o clique envia a melhor qualidade de vídeo com o formato final padrão das configurações do app (num arquivo direto, o próprio arquivo). Em ambos os casos o pedido vai marcado como já escolhido (`chosen` no IPC) e o app não abre o diálogo "Adicionar". O link secundário "Abrir no aplicativo" continua levando ao diálogo, com fila e pasta de destino. A preferência do app em Configurações, Geral, agora vale só para pedidos de vídeo sem escolha (de versões antigas da extensão). Os downloads comuns capturados do navegador seguem indo direto, sem confirmação (veja as pendências). O projeto não contorna DRM.

### Imagens desta página

"Imagens desta página" (popup ou menu do botão direito) abre uma galeria das imagens da aba, inclusive as de carregamento preguiçoso, com filtros de tamanho e tipo, subpasta e numeração em sequência (`001.jpg`, `002.jpg`...).
