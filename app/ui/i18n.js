"use strict";

// Interface translations. The source language is English: every visible string
// in app.js and index.html is written in English and wrapped in `t()` or `tn()`.
// PT_BR maps each English string to Brazilian Portuguese. Missing entries fall
// back to English.
//
// Keys may start with a context ("filter|Paused") when the same English text
// needs different translations; the context is dropped from the English output.
// Plural entries (used by `tn`) map the singular English form to
// [Portuguese singular, Portuguese plural].
//
// Loaded before app.js; it defines the globals `LANG`, `LOCALE`, `t`, `tn`,
// `defaultName` and `translatePage`, and translates the static page as soon as it runs.

const PT_BR = {
  // Statuses and stages
  "Queued": "Na fila",
  "Downloading": "Baixando",
  "Paused": "Pausado",
  "Completed": "Concluído",
  "Failed": "Falhou",
  "Preparing": "Preparando",
  "Preparing…": "Preparando…",
  "Recording live": "Gravando ao vivo",
  "Merging tracks": "Juntando faixas",
  "Moving…": "Movendo…",
  "Finished": "Finalizado",
  "{n} failed": ["{n} falhou", "{n} falharam"],

  // Protocols, days and file kinds
  "Default": "Padrão",
  "Automatic": "Automático",
  "Sun": "Dom",
  "Mon": "Seg",
  "Tue": "Ter",
  "Wed": "Qua",
  "Thu": "Qui",
  "Fri": "Sex",
  "Sat": "Sáb",
  "Video": "Vídeo",
  "Audio": "Áudio",
  "Image": "Imagem",
  "Document": "Documento",
  "Compressed": "Compactado",
  "Program": "Programa",
  "File": "Arquivo",
  "{kind} (media)": "{kind} (mídia)",

  // Toolbar and main window
  "Add": "Adicionar",
  "Add a file, video, playlist or stream (Ctrl+N)": "Adicionar arquivo, vídeo, playlist ou stream (Ctrl+N)",
  "Selected download": "Download selecionado",
  "Start": "Iniciar",
  "Pause": "Pausar",
  "Resume": "Retomar",
  "Finish": "Encerrar",
  "Stops a live recording and saves what was recorded so far": "Encerra uma gravação ao vivo e salva o que já foi gravado",
  "Restart": "Reiniciar",
  "Remove": "Remover",
  "Remove (Delete; Shift+Delete also deletes the files)": "Remover (Delete; Shift+Delete também apaga os arquivos)",
  "Open": "Abrir",
  "Folder": "Pasta",
  "Open file location": "Abrir local do arquivo",
  "All": "Todos",
  "Pause all": "Pausar todos",
  "Resume all": "Retomar todos",
  "View": "Visualização",
  "List": "Lista",
  "Compact list": "Lista compacta",
  "Blocks": "Blocos",
  "Blocks with preview": "Blocos com prévia",
  "Block size": "Tamanho dos blocos",
  "size|S": "P",
  "size|M": "M",
  "size|L": "G",
  "Settings": "Configurações",
  "Nothing here.": "Nada por aqui.",
  "Load more": "Carregar mais",
  "Close": "Fechar",
  "Releases at {date}.": "Libera em {date}.",
  "Download quota exhausted: new bytes are waiting.": "Cota de download esgotada: novos bytes aguardam.",

  // Sidebar
  "Downloads": "Downloads",
  "In progress": "Em andamento",
  "filter|Paused": "Pausados",
  "filter|Completed": "Concluídos",
  "filter|Failed": "Com falha",
  "Categories": "Categorias",
  "Queues": "Filas",
  "History": "Histórico",
  "Older completed": "Concluídos antigos",

  // List columns and groups
  "Size": "Tamanho",
  "Progress": "Progresso",
  "Speed": "Velocidade",
  "column|Start": "Início",
  "column|End": "Fim",
  "Status": "Estado",
  "Type": "Tipo",
  "URL": "Endereço",
  "Drag to adjust the width": "Arraste para ajustar a largura",
  "Visible columns": "Colunas visíveis",
  "Restore default columns": "Restaurar colunas padrão",
  "Collapse": "Recolher",
  "Expand": "Expandir",
  "{n} item": ["{n} item", "{n} itens"],

  // Details panel
  "Details": "Detalhes",
  "Close details": "Fechar detalhes",
  "Selected": "Selecionados",
  "{n} download": ["{n} download", "{n} downloads"],
  "Downloaded": "Baixado",
  "{done} of {total}": "{done} de {total}",
  "Protocol": "Protocolo",
  "Queue": "Fila",
  "Category": "Categoria",
  "Priority": "Prioridade",
  "Connections": "Conexões",
  "Limit": "Limite",
  "Stage": "Etapa",
  "Segments": "Segmentos",
  "Recorded": "Gravado",
  "Created": "Criado",
  "Started": "Iniciado",
  "Error": "Erro",
  "Properties…": "Propriedades…",
  "Properties": "Propriedades",

  // Context menu
  "Move to queue": "Mover para a fila",
  "Retry failed items": "Tentar de novo as falhas",
  "Copy URLs": "Copiar endereços",
  "Copy URL": "Copiar endereço",
  "Move file…": "Mover arquivo…",
  "Remove {n}…": "Remover {n}…",
  "Remove…": "Remover…",

  // Dialogs
  "Close (Esc)": "Fechar (Esc)",
  "Cancel": "Cancelar",
  "Save": "Salvar",
  "Saved.": "Salvo.",
  "Default folder": "Pasta padrão",
  "Choose…": "Escolher…",
  "Default queue": "Fila padrão",
  "{n} URL was already in the list.": ["{n} endereço já estava na lista.", "{n} endereços já estavam na lista."],
  "{n} request was removed before finishing.": ["{n} pedido foi removido antes de concluir.", "{n} pedidos foram removidos antes de concluir."],

  // Add dialog
  "Add download": "Adicionar download",
  "Link to a file, video, playlist or stream (.m3u8/.mpd). Several files: one per line.": "Link de arquivo, vídeo, playlist ou stream (.m3u8/.mpd). Vários arquivos: um por linha.",
  "Default folder (or the category's)": "Pasta padrão (ou a da categoria)",
  "Downloads folder": "pasta Downloads",
  "Empty: uses the default folder or the file's category folder.": "Vazio: usa a pasta padrão ou a da categoria do arquivo.",
  "Full path: {path}": "Caminho completo: {path}",
  "Saved in: {path} (start with \\ or / or C:\\ for a full path)": "Fica em: {path} (comece com \\ ou / ou C:\\ para um caminho completo)",
  "Optional": "Opcional",
  "File name": "Nome do arquivo",
  "Username": "Usuário",
  "Password": "Senha",
  "Expected SHA-256": "SHA-256 esperado",
  "Download": "Baixar",
  "Download selected": "Baixar selecionados",
  "Looking for the tracks on YouTube… (a large playlist takes up to a minute)": "Procurando as faixas no YouTube… (uma playlist grande leva até um minuto)",
  "Analyzing… (video pages take a few seconds)": "Analisando… (páginas de vídeo levam alguns segundos)",
  "Download only the video in this link": "Baixar só o vídeo deste link",
  "Show the whole playlist": "Ver a playlist inteira",
  "No video found: {error}": "Nenhum vídeo encontrado: {error}",
  "This content has DRM and cannot be downloaded. AIDM does not bypass protections.": "Este conteúdo tem DRM e não pode ser baixado. O AIDM não contorna proteções.",
  "Could not analyze: {error}": "Não foi possível analisar: {error}",
  "{n} of {total} selected": "{n} de {total} selecionados",
  "about {size}": "cerca de {size}",
  "{duration} of audio": "{duration} de áudio",
  "{duration} of video": "{duration} de vídeo",
  "{n} without a duration, left out of the estimate": "{n} sem duração, fora da estimativa",
  "{n} track with no match on YouTube": ["{n} faixa sem correspondência no YouTube", "{n} faixas sem correspondência no YouTube"],
  "Spotify uses DRM: each track is downloaded from YouTube, from the video with the closest duration. Hover over a track to see the chosen video.": "O Spotify tem DRM: cada faixa é baixada do YouTube, do vídeo com a duração mais próxima. Passe o mouse numa faixa para ver o vídeo escolhido.",
  "Quality (applies to all)": "Qualidade (vale para todos)",
  "Paste a URL. Videos and playlists show their qualities here.": "Cole um endereço. Vídeos e playlists mostram as qualidades aqui.",
  "{n} URLs: each one becomes a file download.": "{n} endereços: cada um vira um download de arquivo.",
  "File download.": "Download de arquivo.",
  "Is it a page with a video? Look for videos in it": "É uma página com vídeo? Procurar vídeos nela",
  "{n} URLs": "{n} endereços",
  "Could not add: {error}": "Não foi possível adicionar: {error}",
  "Add paused": "Adicionar pausado",
  "less than 1 min": "menos de 1 min",

  // Media choices
  "Automatic (MP4 or MKV)": "Automático (MP4 ou MKV)",
  "Original, no conversion": "Original, sem conversão",
  "Merges video and audio into MP4 when the codecs allow it, otherwise into MKV. No re-encoding.": "Junta vídeo e áudio em MP4 quando os codecs permitem, senão em MKV. Sem recodificar.",
  "Always .mp4, only changing the container (no re-encoding, no loss). Video in H.264, VP9 or AV1 and audio in AAC or Opus, as the site delivers them. Older players may not open VP9/AV1.": "Sempre .mp4, só trocando o recipiente (sem recodificar, sem perda). Vídeo em H.264, VP9 ou AV1 e áudio AAC ou Opus, como o site entrega. Players antigos podem não abrir VP9/AV1.",
  "Always .mkv, only changing the container (no re-encoding, no loss). Accepts any codec.": "Sempre .mkv, só trocando o recipiente (sem recodificar, sem perda). Aceita qualquer codec.",
  "The track as the site delivers it, with no conversion. On YouTube it is usually AAC in .m4a (about 128 kb/s) or Opus in .webm.": "A faixa como o site entrega, sem conversão. No YouTube costuma ser AAC em .m4a (cerca de 128 kb/s) ou Opus em .webm.",
  "AAC audio in .m4a. No conversion when the site already delivers AAC (YouTube); otherwise it converts.": "Áudio AAC em .m4a. Sem conversão quando o site já entrega AAC (YouTube); senão converte.",
  "Converts to high-quality VBR MP3 (about 220 to 260 kb/s). Takes longer and loses a little quality, but plays on any device.": "Converte para MP3 VBR de alta qualidade (cerca de 220 a 260 kb/s). Leva mais tempo e perde um pouco de qualidade, mas toca em qualquer aparelho.",
  "Opus audio in .opus. No conversion when the site already delivers Opus (YouTube).": "Áudio Opus em .opus. Sem conversão quando o site já entrega Opus (YouTube).",
  "Original": "Original",
  "Final format": "Formato final",
  "Final format (conversion)": "Formato final (conversão)",
  "Download as": "Baixar como",
  "No quality available for this URL.": "Nenhuma qualidade disponível para este endereço.",
  "Quality": "Qualidade",
  "ffmpeg not found. Without it, separate video and audio cannot be merged and subtitles cannot be embedded. Reinstall the app to restore it.": "ffmpeg não encontrado. Sem ele não dá para juntar vídeo e áudio separados nem embutir legendas. Reinstale o aplicativo para restaurá-lo.",
  "Live stream: recording starts now and continues until you stop it or until the limit below.": "Transmissão ao vivo: a gravação começa agora e segue até você encerrar ou até o limite abaixo.",
  "Best quality": "Melhor qualidade",
  "No video (audio only)": "Sem vídeo (só áudio)",
  "Default audio": "Áudio padrão",
  "{n} channels": "{n} canais",
  "No audio": "Sem áudio",
  "forced": "forçada",
  "Embedded in the video": "Embutidas no vídeo",
  "Separate .vtt files": "Arquivos .vtt separados",
  "No limit": "Sem limite",
  "{kind} live": "{kind} ao vivo",
  "Subtitles": "Legendas",
  "Subtitle output": "Saída das legendas",
  "Record at most (minutes)": "Gravar no máximo (minutos)",

  // Remove and properties
  "Remove downloads": "Remover downloads",
  "Remove download": "Remover download",
  "Remove {n} downloads from the list?": "Remover {n} downloads da lista?",
  "Remove “{name}” from the list?": "Remover “{name}” da lista?",
  "Also delete the files from disk": "Apagar também os arquivos do disco",
  "URL (replace it when the link expires)": "Endereço (troque quando o link expirar)",
  "Limit (KB/s)": "Limite (KB/s)",

  // Settings
  "General": "Geral",
  "Proxy and certificates": "Proxy e certificados",
  "Server rules": "Regras por servidor",
  "Quotas": "Cotas",
  "Saves the settings to a file, without passwords": "Salva as configurações num arquivo, sem senhas",
  "Export...": "Exportar...",
  "Loads the settings from an exported file": "Traz as configurações de um arquivo exportado",
  "Import...": "Importar...",
  "Settings exported to {path}. Passwords and tokens were not included.": "Configurações exportadas para {path}. Senhas e tokens não foram incluídos.",
  "{label}: {created} new, {updated} updated.": "{label}: {created} nova(s), {updated} atualizada(s).",
  "General, proxy and certificates: replaced by the ones in the file.": "Geral, proxy e certificados: substituídos pelos do arquivo.",
  "Interface preferences: replaced by the ones in the file.": "Preferências da interface: substituídas pelas do arquivo.",
  "Settings imported.": "Configurações importadas.",
  "Import settings": "Importar configurações",
  "File: {path}": "Arquivo: {path}",
  "The file contains no settings.": "O arquivo não traz nenhuma configuração.",
  "Items with the same name (or the same server) are updated; new ones are created. Nothing is deleted.": "Itens com o mesmo nome (ou o mesmo servidor) são atualizados; os novos são criados. Nada é apagado.",
  "Passwords not included: {n} rule with a username will need its password again.": ["Senhas não incluídas: {n} regra com usuário vai precisar da senha de novo.", "Senhas não incluídas: {n} regras com usuário vão precisar da senha de novo."],
  "Passwords and tokens are not part of the file.": "Senhas e tokens não fazem parte do arquivo.",
  "Import": "Importar",
  "User's Downloads folder": "Pasta Downloads do usuário",
  "Next to the destination (hidden .aidm-… folder)": "Junto do destino (pasta oculta .aidm-…)",
  "Fixed folder": "Pasta fixa",
  "Folder for temporary files": "Pasta para os temporários",
  "Temporary folder": "Pasta temporária",
  "Choose the temporary folder.": "Escolha a pasta temporária.",
  "Temporary files while downloading": "Arquivos temporários durante o download",
  "Partial data stays in a hidden folder until the end, and only then does the finished file go to the destination. A fixed folder on another disk requires copying the file at the end (status \"{moving}\"). Downloads already started stay in the folder where they started.": "Os dados parciais ficam numa pasta oculta até o fim, e só então o arquivo pronto vai para o destino. Uma pasta fixa em outro disco exige copiar o arquivo no final (status \"{moving}\"). Downloads já começados continuam na pasta em que começaram.",
  "Connections per download": "Conexões por download",
  "Retries": "Novas tentativas",
  "Limit per download (KB/s)": "Limite por download (KB/s)",
  "Total limit (KB/s)": "Limite total (KB/s)",
  "Final format for page videos": "Formato final de vídeos de páginas",
  "Final format for audio only": "Formato final do somente áudio",
  "Notify when a download finishes or fails": "Avisar quando um download terminar ou falhar",
  "Offer to download copied links": "Oferecer baixar links copiados",
  "Browser videos with no choice yet: open the \"Add\" dialog (the extension lets you choose in the browser itself)": "Vídeos do navegador ainda sem escolha: abrir o diálogo \"Adicionar\" (a extensão escolhe no próprio navegador)",
  "Closing the window keeps the app in the tray": "Fechar a janela mantém o app na bandeja",
  "Minimizing the window hides the app in the tray": "Minimizar a janela esconde o app na bandeja",
  "Thumbnails in the tray menu": "Miniaturas no menu da bandeja",
  "Start with the system (in the tray)": "Iniciar com o sistema (na bandeja)",
  "App default": "Padrão do aplicativo",
  "Chrome on Windows": "Chrome no Windows",
  "Edge on Windows": "Edge no Windows",
  "Firefox on Windows": "Firefox no Windows",
  "Safari on macOS": "Safari no macOS",
  "Other...": "Outro...",
  "Custom User-Agent": "User-Agent personalizado",
  "Identification sent to servers. The default presents itself as the app; choose a browser if a site refuses the download. Server rules can use a different one.": "Identificação enviada aos servidores. O padrão se apresenta como o aplicativo; escolha um navegador se algum site recusar o download. Regras por servidor podem usar outro.",
  "Use the system proxy": "Usar o proxy do sistema",
  "Never use a proxy (direct connection)": "Nunca usar proxy (conexão direta)",
  "Use this proxy:": "Usar este proxy:",
  "http://host:port or socks5://user:password@host:port": "http://host:porta ou socks5://usuario:senha@host:porta",
  "Enter the proxy address.": "Informe o endereço do proxy.",
  "Enter the User-Agent.": "Informe o User-Agent.",
  "Proxy": "Proxy",
  "Proxy address": "Endereço do proxy",
  "The username and password in the URL are encrypted and not shown again. Saving the same address without them keeps the current ones. HTTP/3 is only used without a proxy.": "Usuário e senha na URL ficam cifrados e não são mostrados de novo. Salvar o mesmo endereço sem eles mantém os atuais. O HTTP/3 só é usado sem proxy.",
  "Extra root certificates (PEM), for networks with TLS inspection or servers with their own certificate": "Certificados raiz extras (PEM), para redes com inspeção TLS ou servidores com certificado próprio",
  "Delete": "Excluir",
  "Name": "Nome",
  "Concurrent": "Simultâneos",
  "Active": "Ativa",
  "Schedule (HH:MM-HH:MM)": "Horário (HH:MM-HH:MM)",
  "Days": "Dias",
  "Always": "Sempre",
  "Invalid schedule. Use HH:MM-HH:MM.": "Horário inválido. Use HH:MM-HH:MM.",
  "When categories are off, all files go to the default folder. Turn a category on to put files with those extensions in its folder.": "Desligadas, todos os arquivos vão para a pasta padrão. Ligue uma categoria para separar os arquivos com aquelas extensões na pasta dela.",
  "Extensions (separated by spaces)": "Extensões (separadas por espaço)",
  "Put these files in the category folder": "Separar estes arquivos na pasta da categoria",
  "Choose folder": "Escolher pasta",
  "Server (e.g. *.example.com)": "Servidor (ex.: *.exemplo.com)",
  "Keep": "Manter",
  "Limit (MB)": "Limite (MB)",
  "Period (hours)": "Período (horas)",
  "Used": "Usado",

  // Default names that storage gives new databases (display only)
  "default|Main": "Principal",
  "default|Compressed": "Compactados",
  "default|Documents": "Documentos",
  "default|Music": "Músicas",
  "default|Video": "Vídeos",
  "default|Programs": "Programas",
  "default|Group": "Grupo",

  // Language
  "Language": "Idioma",
  "Automatic (system)": "Automático (sistema)",

  // Events and banners
  "Credential vault unavailable: {error}": "Cofre de credenciais indisponível: {error}",
  "Error saving the list: {error}": "Erro ao gravar a lista: {error}",
  "Copied link: {url}": "Link copiado: {url}",
};

// The "language" preference ("auto", "en" or "pt-BR") is mirrored in
// localStorage, so the page can be translated before anything else loads.
// On "auto": Portuguese for any "pt" locale (pt-BR, pt-PT, pt), English
// otherwise. WebKitGTK derives navigator.language from the process locale
// (LANG/LANGUAGE), WebView2 and WKWebView from the system language.
const LANGUAGE_KEY = "aidm.language";
const LANGUAGE_CHOICE = localStorage.getItem(LANGUAGE_KEY) ?? "auto";
const LANG = LANGUAGE_CHOICE === "en" || LANGUAGE_CHOICE === "pt-BR"
  ? LANGUAGE_CHOICE
  : /^pt\b/i.test(navigator.language ?? "") ? "pt-BR" : "en";

/** Applies the saved preference: reloads the page when the language changed. */
function syncLanguage(language) {
  const wanted = language === "en" || language === "pt-BR" ? language : "auto";
  if (wanted === LANGUAGE_CHOICE) return;
  localStorage.setItem(LANGUAGE_KEY, wanted);
  location.reload();
}
const LOCALE = LANG === "pt-BR" ? "pt-BR" : "en-US";

function interpolate(text, vars) {
  if (!vars) return text;
  return text.replace(/\{(\w+)\}/g, (match, key) => (key in vars ? String(vars[key]) : match));
}

// English source without the optional "context|" prefix.
function sourceText(key) {
  const bar = key.indexOf("|");
  return bar > 0 && !key.slice(0, bar).includes(" ") ? key.slice(bar + 1) : key;
}

/** Translates `key` and fills `{name}` placeholders from `vars`. */
function t(key, vars) {
  const entry = LANG === "pt-BR" ? PT_BR[key] : undefined;
  const text = typeof entry === "string" ? entry : Array.isArray(entry) ? entry[1] : sourceText(key);
  return interpolate(text, vars);
}

/** Plural: `one` for n === 1, `other` otherwise. `{n}` is always available. */
function tn(one, other, n, vars = {}) {
  const all = { n, ...vars };
  const entry = LANG === "pt-BR" ? PT_BR[one] : undefined;
  if (Array.isArray(entry)) return interpolate(entry[n === 1 ? 0 : 1], all);
  return interpolate(n === 1 ? one : other, all);
}

// Default queue, category and group names created by storage are English. They
// are translated for display only when the name is exactly one of them; any
// other name (or an edited one) is shown as is and never written back.
const DEFAULT_NAMES = new Set(["Main", "Compressed", "Documents", "Music", "Video", "Programs", "Group"]);
function defaultName(name) {
  return DEFAULT_NAMES.has(name) ? t(`default|${name}`) : name;
}

// Static text in the HTML: `data-i18n` translates the text (its value, when
// given, is the key; otherwise the current text is), `data-i18n-title`,
// `data-i18n-label` and `data-i18n-placeholder` translate those attributes.
function translatePage(root = document) {
  const attrs = { i18nTitle: "title", i18nLabel: "aria-label", i18nPlaceholder: "placeholder" };
  for (const node of root.querySelectorAll("[data-i18n], [data-i18n-title], [data-i18n-label], [data-i18n-placeholder]")) {
    if (node.dataset.i18n !== undefined) node.textContent = t(node.dataset.i18n || node.textContent.trim());
    for (const [data, attr] of Object.entries(attrs)) {
      if (node.dataset[data] === undefined) continue;
      const key = node.dataset[data] || node.getAttribute(attr);
      if (key) node.setAttribute(attr, t(key));
    }
  }
  document.documentElement.lang = LANG;
}

translatePage();
