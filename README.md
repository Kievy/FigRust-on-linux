<div align="center">

<img src="packaging/figrust.svg" width="96" alt="FigRust">

# FigRust

**Figma para Linux, nativo.** Um cliente desktop em Rust (GTK + WebKitGTK), sem Electron e sem
Chromium embutido, com **servidor MCP próprio** para agentes de IA lerem e editarem o arquivo
aberto, tudo rodando localmente.

![Rust](https://img.shields.io/badge/Rust-2024-dea584?logo=rust&logoColor=white)
![GTK](https://img.shields.io/badge/GTK3-WebKitGTK-4a86cf?logo=gtk&logoColor=white)
![MCP](https://img.shields.io/badge/MCP-Streamable%20HTTP-111111)
![Linux](https://img.shields.io/badge/Linux-x86__64-fcc624?logo=linux&logoColor=black)
![License](https://img.shields.io/badge/licen%C3%A7a-MIT-14ae5c)

</div>

---

## Por que existe

Não existe Figma oficial para Linux. As alternativas embrulham o figma.com em Electron, ou seja,
um Chromium inteiro a mais na memória. O FigRust usa o WebKitGTK que já vem com o sistema, dentro
de uma janela GTK nativa:

- **Binário de ~3,5 MB.** O motor web é o do sistema, compartilhado com outros apps.
- **Abas em segundo plano não desenham**, então só gastam GPU quando estão na frente.
- **MCP local:** Claude Code, Cursor e outros agentes conversam com o arquivo aberto pela
  [Plugin API](https://www.figma.com/plugin-docs/) pública. Nada passa por servidores de MCP de
  terceiros, e não há limite de chamadas.

## Recursos

| | |
|---|---|
| 🗂️ **Abas como no Figma desktop** | Aba **Home** fixa (casinha) com seus arquivos; cada arquivo abre na própria aba. Clicar num arquivo já aberto leva para a aba dele, e "voltar para arquivos" volta para a Home. A sessão é restaurada ao reabrir. |
| 🔐 **Login pelo navegador** | "Continue with Google" / SSO abre no seu navegador padrão. Ao aprovar, o navegador devolve um link `figma://` e o app entra sozinho. |
| 🔤 **Fontes locais** | Fontes do sistema, de `~/.fonts`, `~/.local/share/fonts` e de **tudo que o fontconfig conhece**, então gerenciadores como **Fontin** e **FontBase** funcionam. Fontes ativadas com o app aberto aparecem em segundos. |
| 🤖 **Servidor MCP** | `http://127.0.0.1:3845/mcp` com 15 tools: ler camadas, gerar código, tirar screenshots, exportar assets, editar o arquivo. |
| 🟢 **Status visível** | Luz ao lado de "MCP" na barra: verde quando tudo está rodando, vermelha quando há problema (passe o mouse para ver o motivo). |
| 🔗 **"Abrir no app"** | Links `figma://` e "Open in desktop app" do navegador abrem no FigRust. |
| ⌨️ **Atalhos nativos** | Abas, recarregar e tela cheia ficam no app; o resto dos atalhos vai para o Figma. |

## Instalação

### Pacotes prontos

Baixe na página de [**Releases**](https://github.com/Kievy/FigRust-on-linux/releases/latest):

| Distro | Arquivo | Como instalar |
|---|---|---|
| Debian / Ubuntu 22.04+ | `figrust_*_amd64.deb` | `sudo apt install ./figrust_*_amd64.deb` |
| Fedora / openSUSE | `figrust-*.x86_64.rpm` | `sudo dnf install ./figrust-*.x86_64.rpm` |
| Arch / Manjaro | `figrust-*-x86_64.pkg.tar.zst` | `sudo pacman -U figrust-*.pkg.tar.zst` (ou use o `PKGBUILD`) |
| Qualquer distro | `FigRust-*-x86_64.AppImage` | `chmod +x FigRust-*.AppImage && ./FigRust-*.AppImage` |

O AppImage usa o WebKitGTK do sistema, então instale `webkit2gtk-4.1` antes
(Debian/Ubuntu: `libwebkit2gtk-4.1-0`; Fedora: `webkit2gtk4.1`). Os pacotes `.deb`, `.rpm` e
Arch já puxam essa dependência sozinhos. O `SHA256SUMS.txt` da release confere a integridade
dos arquivos.

### Compilar do código

#### 1. Dependências

<details open>
<summary><b>Arch / Manjaro / Omarchy</b></summary>

```bash
sudo pacman -S --needed base-devel rust webkit2gtk-4.1 gtk3 libsoup3
```
</details>

<details>
<summary><b>Debian / Ubuntu (24.04+)</b></summary>

```bash
sudo apt install build-essential cargo libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev
```
</details>

<details>
<summary><b>Fedora</b></summary>

```bash
sudo dnf install cargo gcc webkit2gtk4.1-devel gtk3-devel libsoup3-devel
```
</details>

Rust 1.85 ou mais novo (edition 2024). Use `rustup update` se a versão da distro for antiga.

#### 2. Compilar e instalar

```bash
git clone https://github.com/Kievy/FigRust-on-linux.git
cd FigRust-on-linux
./install.sh
```

O `install.sh` compila em modo release, instala o binário em `~/.local/bin/figrust`, adiciona o
atalho no menu de aplicativos e registra o FigRust como handler de links `figma://`. Para outro
prefixo: `PREFIX=/usr/local ./install.sh`.

Para só testar sem instalar: `cargo run --release`.

## Primeiros passos

1. Abra **Figma (FigRust)** pelo menu de aplicativos, ou rode `figrust`.
2. Na tela de login, escolha **Continue with Google** (ou SSO). O login abre no seu navegador.
   Entre lá e aprove; quando o navegador perguntar se pode abrir o FigRust, permita. Login com
   e-mail e senha funciona direto na janela.
3. Pronto: a aba Home mostra seus arquivos. Clique num arquivo para abri-lo em uma aba nova.

## Usando com agentes de IA (MCP)

O servidor sobe junto com o app em `http://127.0.0.1:3845/mcp` (Streamable HTTP, JSON-RPC 2.0).
Ele só funciona com o FigRust aberto e só age em arquivos abertos em alguma aba.

**Claude Code**

```bash
claude mcp add --transport http figma http://127.0.0.1:3845/mcp
```

O menu ☰ → **Copy MCP setup command** copia esse comando já com o token, se você ligou a
autenticação.

**Cursor, Windsurf, VS Code e outros clientes**

```json
{
  "mcpServers": {
    "figma": { "url": "http://127.0.0.1:3845/mcp" }
  }
}
```

### Tools

| Tool | O que faz |
|---|---|
| `list_open_files` | Abas abertas, `fileKey` de cada uma e qual está na frente |
| `open_file` | Abre (ou foca) um link do figma.com |
| `get_file_info` | Arquivo, usuário, páginas e seleção atual |
| `get_metadata` | Árvore de camadas: tipo, nome, id, posição, tamanho, texto |
| `get_design_context` | Markup com CSS (auto layout → flexbox, cores, bordas, sombras, tipografia), tokens, componentes e assets |
| `get_screenshot` | Imagem de uma camada (ou do editor), opcionalmente salva em arquivo |
| `get_variable_defs` | Variáveis por coleção e modo, com nomes de CSS custom properties |
| `get_styles` | Estilos locais de cor, texto, efeito e grid |
| `search_components` | Componentes e component sets do arquivo |
| `find_nodes` | Busca por nome (aceita `*`), tipo e texto |
| `get_text` | Todo o texto de uma camada |
| `export_assets` | Exporta PNG, JPG, SVG ou PDF para uma pasta |
| `select_nodes` | Seleciona e dá zoom em camadas no editor |
| `use_figma` ✎ | Executa JavaScript na Plugin API (`figma`, `print`); cada execução vira um passo de undo |
| `set_text` ✎ | Troca o texto de uma camada, carregando as fontes sozinho |

✎ Tools de edição ficam **desligadas por padrão**. Ligue em ☰ → **MCP: allow editing tools**.

Exemplos de pedidos para o agente:

> *"Pega o design context do frame selecionado e implementa em React + Tailwind."*
> *"Cria um card de login no arquivo aberto."*
> *"Exporta todos os ícones da página Icons como SVG."*

## Privacidade e segurança

- **Seus dados ficam na sua máquina.** O login (cookies), o cache e as configurações ficam em
  `~/.local/share/figrust`, `~/.cache/figrust` e `~/.config/figrust`, nunca na pasta do projeto.
- **O MCP só escuta em `127.0.0.1`.** Requisições com `Origin` de sites externos recebem 403, e
  `Host` diferente de localhost recebe 421 (proteção contra DNS rebinding). Opcionalmente, exija
  um token Bearer com `"requireAuth": true`.
- **O helper de fontes** (`127.0.0.1:44950`) só responde a páginas do figma.com e só entrega
  arquivos que ele mesmo listou como fontes.
- **Edição pelo MCP é opt-in**, e todo `use_figma` pode ser desfeito com `Ctrl+Z`.

## Configuração

Arquivo `~/.config/figrust/settings.json` (☰ → **Open settings file**):

```jsonc
{
  "app": {
    "homeUrl": "https://www.figma.com/files/recents",
    "restoreTabs": true,          // reabre os arquivos da última sessão
    "developerTools": false,      // F12 abre o inspetor do WebKit
    "userAgent": "",              // vazio = padrão (Safari)
    "figmaAgentEnabled": true,    // helper local (fontes, "abrir no app")
    "exportDir": null             // padrão: ~/Pictures
  },
  "mcp": {
    "enabled": true,
    "port": 3845,
    "enableWriteTools": false,
    "requireAuth": false,
    "authToken": ""               // gerado sozinho se requireAuth = true
  },
  "fonts": {
    "enabled": true,
    "extraDirs": []               // pastas extras de fontes
  }
}
```

Variável de ambiente: `FIGRUST_NO_DMABUF=1` desliga o renderer DMA-BUF do WebKit (resolve tela
preta em alguns drivers NVIDIA).

### Atalhos

| Atalho | Ação |
|---|---|
| `Ctrl+T` | Ir para a Home |
| `Ctrl+W` | Fechar aba |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Próxima / anterior |
| `Ctrl+Shift+T` | Reabrir aba fechada |
| `Alt+1…9` | Ir para a aba N |
| `F5` · `F11` · `F12` | Recarregar · tela cheia · inspetor |

## Como funciona

```
thread GTK                                         thread "services" (tokio)
┌────────────────────────────────────────┐         ┌──────────────────────────────────┐
│ janela + barra de abas (GTK)           │  UiCmd  │ axum :3845  /mcp      → mcp/tools │
│ gtk::Stack ─ uma WebView por aba       │◄────────┤ axum :44950 /figma/*  (fontes)   │
│ call_async_javascript_function         │         └──────────────────────────────────┘
│   └─ mcp/page/runtime.js (Plugin API)  │                         ▲
│ script na página ─ ponte p/ o helper ──┼─────────────────────────┘
└────────────────────────────────────────┘
```

- **Tools MCP:** cada tool (`src/mcp/tools.rs`) chama uma operação de
  `src/mcp/page/runtime.js`, que roda dentro da aba usando a Plugin API pública. Os parâmetros
  entram como argumento da função (GVariant → JS), nunca concatenados no código. O Rust escolhe a
  aba, espera o editor carregar, aplica timeout e converte o resultado em texto, imagem ou
  arquivos.
- **Fontes:** com user agent do Safari, o figma.com procura o helper em
  `https://figmadaemon.com:44960`, e no Chromium em `http://127.0.0.1:44950`. O WebKitGTK não
  alcança nenhum dos dois a partir de uma página https, então um script na página encaminha essas
  chamadas para o app, que fala com o próprio helper.
- **Ícone:** o repositório traz um ícone próprio, porque o logo do Figma é marca registrada e
  não é redistribuído aqui. Na primeira execução, o app baixa o ícone que o próprio figma.com
  publica e o instala só para o seu usuário (`~/.local/share/icons`), então o menu e a janela
  passam a mostrar o logo do Figma.
- **Login:** usa o fluxo `app_auth` do figma.com, o mesmo dos apps desktop. O app pede uma
  autorização, você aprova no navegador, e o segredo devolvido em `figma://app_auth/redeem` é
  trocado pela sessão dentro do app.

## Problemas comuns

| Sintoma | Solução |
|---|---|
| Luz vermelha / "port 3845 in use" | Outro app (por exemplo, o Figma oficial via Wine) está usando a porta. Feche-o ou mude `mcp.port`. |
| Tela preta | Rode com `FIGRUST_NO_DMABUF=1 figrust`. |
| O login com Google não volta para o app | Confira se `xdg-mime query default x-scheme-handler/figma` aponta para `io.github.figrust.FigRust.desktop`; rode o `install.sh` de novo. |
| Fonte recém-ativada não aparece | Aguarde alguns segundos e aperte `F5` na aba do arquivo. |
| Tool responde "editor not ready" | Clique uma vez na aba do arquivo: o editor só inicia depois que a aba foi exibida. |

## Desenvolvimento

```bash
cargo test                 # servidor e tools contra uma aba simulada
node --test tests/*.test.mjs         # runtime da página contra uma Plugin API simulada
RUST_LOG=figrust=debug cargo run --release
```

Estrutura:

```
src/
├── main.rs            # app GTK, instância única, handler figma://
├── ui/app.rs          # janela, abas, Home, login pelo navegador
├── ui/web.rs          # WebContext, WebView, ponte do helper de fontes
├── mcp/server.rs      # servidor MCP (axum)
├── mcp/tools.rs       # definição das tools
├── mcp/page/runtime.js# operações na Plugin API, dentro da aba
├── agent.rs           # helper local: fontes e "abrir no app"
├── health.rs          # estado dos serviços (luz verde/vermelha)
└── settings.rs        # ~/.config/figrust/settings.json
```

### Roadmap

- [ ] Editor em abas que ainda não foram exibidas (tools em segundo plano desde o início)
- [ ] Plugins locais em desenvolvimento (importar pelo manifest)
- [ ] Tela de configurações dentro do app
- [x] Pacotes: .deb, .rpm, Arch, AppImage (GitHub Actions)
- [ ] Publicar no AUR e Flatpak

Contribuições são bem-vindas: abra uma issue ou um PR. Todo o código é original e sob MIT; não
copie código de projetos com licença incompatível (por exemplo, GPL).

## Licença

[MIT](LICENSE).

Figma é marca registrada da Figma, Inc. Este é um projeto independente, sem afiliação nem endosso
da Figma, Inc. Ele só carrega o figma.com oficial e usa a API pública de plugins; você precisa de
uma conta Figma.
