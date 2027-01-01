use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Choice {
    Auto = 0,
    En = 1,
    PtBr = 2,
}

impl Choice {
    pub fn from_code(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" | "en-us" => Self::En,
            "pt" | "pt-br" | "pt_br" => Self::PtBr,
            _ => Self::Auto,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::En => "en",
            Self::PtBr => "pt-BR",
        }
    }
}

static LOOK_PT: AtomicBool = AtomicBool::new(false);
static USER_CHOICE: AtomicU8 = AtomicU8::new(Choice::Auto as u8);

pub fn is_pt_tag(tag: &str) -> bool {
    tag.trim()
        .split(['-', '_'])
        .next()
        .is_some_and(|base| base.eq_ignore_ascii_case("pt"))
}

pub fn set_look_language(tag: Option<&str>) {
    if let Some(tag) = tag.filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("system")) {
        LOOK_PT.store(is_pt_tag(tag), Ordering::Relaxed);
    }
}

pub fn load_choice(dir: &Path) {
    if let Ok(raw) = std::fs::read_to_string(dir.join("language.txt")) {
        set_choice(Choice::from_code(&raw));
    }
}

pub fn save_choice(dir: &Path, choice: Choice) {
    set_choice(choice);
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join("language.txt"), choice.code());
}

pub fn set_choice(choice: Choice) {
    USER_CHOICE.store(choice as u8, Ordering::Relaxed);
}

pub fn choice() -> Choice {
    match USER_CHOICE.load(Ordering::Relaxed) {
        1 => Choice::En,
        2 => Choice::PtBr,
        _ => Choice::Auto,
    }
}

pub fn is_pt() -> bool {
    match choice() {
        Choice::Auto => LOOK_PT.load(Ordering::Relaxed),
        Choice::En => false,
        Choice::PtBr => true,
    }
}

pub fn t(en: &'static str) -> &'static str {
    if !is_pt() {
        return en;
    }
    match en {
        // Window & titlebar
        "Minimize" => "Minimizar",
        "Maximize" => "Maximizar",
        "Restore" => "Restaurar",
        "Close" => "Fechar",
        "Back to downloads · Esc" => "Voltar aos downloads · Esc",
        "Clear search" => "Limpar busca",
        "Search downloads" => "Buscar downloads",
        "Search by name, host or folder  ·  Ctrl+F" => "Buscar por nome, host ou pasta  ·  Ctrl+F",
        "Settings · Ctrl+," => "Configurações · Ctrl+,",

        // Sidebar & filters
        "All" => "Todos",
        "Downloading" => "Baixando",
        "Queued" => "Na fila",
        "Paused" => "Pausado",
        "Seeding" => "Enviando",
        "Finished" => "Concluído",
        "Failed" => "Com falha",
        "Videos" => "Vídeos",
        "Music" => "Músicas",
        "Archives" => "Compactados",
        "Programs" => "Programas",
        "Documents" => "Documentos",
        "Other" => "Outros",
        "File types" => "Tipos de arquivo",
        "Add downloads · Ctrl+N" => "Adicionar downloads · Ctrl+N",
        "Add" => "Adicionar",
        "Downloads" => "Downloads",

        // Sort & toolbar
        "Updating…" => "Atualizando…",
        "Sort downloads" => "Ordenar downloads",
        "Default" => "Padrão",
        "Name" => "Nome",
        "Size" => "Tamanho",
        "Progress" => "Progresso",
        "Speed" => "Velocidade",
        "Remove finished entries and keep files" => "Remover concluídos da lista e manter arquivos",
        "Clear list" => "Limpar lista",
        "Retry failed downloads" => "Tentar novamente os com falha",
        "Retry all" => "Repetir todos",

        // Row actions & states
        "Choose files · Enter" => "Escolher arquivos · Enter",
        "Watch · Enter" => "Assistir · Enter",
        "Watch" => "Assistir",
        "Pause" => "Pausar",
        "Stop sharing" => "Parar envio",
        "Resume" => "Retomar",
        "Retry" => "Tentar novamente",
        "Start now" => "Iniciar agora",
        "Open · Enter" => "Abrir · Enter",
        "Open" => "Abrir",
        "Show in folder" => "Mostrar na pasta",
        "More actions and speed limit" => "Mais ações e limite de velocidade",
        "Remove from list · Delete" => "Remover da lista · Delete",
        "Deleted" => "Excluído",
        "Looking for peers…" => "Procurando pares…",
        "Choose files" => "Escolher arquivos",
        "Limit off" => "Sem limite",
        "Slow mode" => "Modo lento",
        "Slow mode on" => "Modo lento ativo",
        "Download" => "Baixar",
        "Dismiss link" => "Dispensar link",
        "Dismiss error" => "Dispensar erro",
        "Drop to download" => "Solte para baixar",

        // Empty states
        "hyperdownload’s engine is starting…" => "O motor do hyperdownload está iniciando…",
        "Engine unavailable" => "Motor indisponível",
        "Nothing is downloading" => "Nada sendo baixado",
        "Paste a link with Ctrl+V or drop a .torrent file here." => "Cole um link com Ctrl+V ou solte um arquivo .torrent aqui.",
        "No matching downloads" => "Nenhum download encontrado",
        "Try another search or show all downloads." => "Tente outra busca ou mostre todos os downloads.",
        "Show all" => "Mostrar todos",

        // Confirmation dialog
        "Remove from list?" => "Remover da lista?",
        "Cancel" => "Cancelar",
        "Remove" => "Remover",
        "Save" => "Salvar",
        "Completed files stay on disk." => "Arquivos concluídos permanecem no disco.",
        " Sharing will stop." => " O compartilhamento será interrompido.",
        " Unfinished HTTP files will be discarded." => " Arquivos HTTP incompletos serão descartados.",
        "The window closed." => "A janela foi fechada.",

        // Limits & menu
        "Upload" => "Upload",
        "Slow download" => "Download lento",
        "Slow upload" => "Upload lento",
        "Unlimited" => "Ilimitado",
        "Download limit" => "Limite de download",
        "Downloads at once" => "Downloads simultâneos",
        "Speed and queue" => "Velocidade e fila",
        "Enter bytes/s, K for KB/s or M for MB/s. Use 0 for unlimited." => "Informe bytes/s, K para KB/s ou M para MB/s. Use 0 para ilimitado.",
        "The overall speed limit still applies." => "O limite global de velocidade continua valendo.",
        "Example rates include 256K and 1M. Choose 1–10 downloads at once or 0 for unlimited." => "Exemplos: 256K e 1M. Escolha de 1 a 10 downloads simultâneos ou 0 para ilimitado.",
        "Use a whole number from 0 to 10 for downloads at once." => "Use um número inteiro de 0 a 10 para downloads simultâneos.",
        "Enter a rate up to 1,000,000,000 bytes/s, such as 512K or 2M." => "Informe uma taxa até 1.000.000.000 bytes/s, como 512K ou 2M.",
        "Move up · Alt+↑" => "Mover acima · Alt+↑",
        "Move down · Alt+↓" => "Mover abaixo · Alt+↓",

        // Detail pane & tabs
        "Overview" => "Resumo",
        "Files" => "Arquivos",
        "Peers" => "Pares",
        "Trackers" => "Rastreadores",
        "Connections" => "Conexões",
        "Time left" => "Tempo restante",
        "Peers / seen" => "Pares / vistos",
        "Uploaded" => "Enviado",
        "Ratio" => "Proporção",
        "Received" => "Recebido",
        "Added" => "Adicionado",
        "Copy magnet link" => "Copiar link magnet",
        "Copy link" => "Copiar link",
        "Link copied" => "Link copiado",
        "Last minute" => "Último minuto",
        "Info hash" => "Info hash",
        "Source" => "Origem",
        "Verified SHA-256" => "SHA-256 verificado",
        "Loading peers…" => "Carregando pares…",
        "Resume to connect to peers." => "Retome para conectar aos pares.",
        "No peers connected." => "Nenhum par conectado.",
        "Unknown client" => "Cliente desconhecido",
        "Loading trackers…" => "Carregando rastreadores…",
        "No trackers listed for this torrent." => "Nenhum rastreador listado para este torrent.",
        "Configured trackers" => "Rastreadores configurados",
        "No byte ranges reported." => "Nenhuma faixa de bytes informada.",
        "Open-ended stream" => "Fluxo contínuo",
        "Waiting" => "Aguardando",
        "Close details · Esc or F9" => "Fechar detalhes · Esc ou F9",
        "Narrow pane" => "Estreitar painel",
        "Widen pane" => "Alargar painel",
        "Just now" => "Agora mesmo",
        "1 day ago" => "há 1 dia",

        // Detail files
        "Play" => "Reproduzir",
        "Use as subtitles" => "Usar como legenda",
        "Opening player…" => "Abrindo reprodutor…",
        "Included" => "Incluído",
        "Partly included" => "Parcialmente incluído",
        "Skipped" => "Ignorado",
        "Loading files…" => "Carregando arquivos…",
        "Suggested" => "Sugeridos",
        "Only videos" => "Só vídeos",
        "None" => "Nenhum",
        "Choose at least one file" => "Escolha ao menos um arquivo",
        "Apply" => "Aplicar",
        "Saving…" => "Salvando…",

        // Add sheet
        "Add downloads" => "Adicionar downloads",
        "Paste links, one per line" => "Cole os links, um por linha",
        "Download folder" => "Pasta de downloads",
        "Links, one per line" => "Links, um por linha",
        "Open .torrent" => "Abrir .torrent",
        "Save to" => "Salvar em",
        "Choose folder" => "Escolher pasta",
        "Enter a full folder path." => "Informe um caminho completo de pasta.",
        "Use subfolders by file type" => "Usar subpastas por tipo de arquivo",
        "Group by file type" => "Agrupar por tipo de arquivo",
        "Add to queue" => "Adicionar à fila",
        "Add paused" => "Adicionar pausado",
        "Starts when a slot opens. Watching starts immediately." => "Inicia quando houver vaga. Assistir começa na hora.",
        "The queue is unlimited. Downloads can start immediately." => "A fila é ilimitada. Os downloads podem iniciar na hora.",
        "Close · Esc" => "Fechar · Esc",
        "Connecting to engine…" => "Conectando ao motor…",
        "Engine offline" => "Motor offline",
        "Download and watch" => "Baixar e assistir",
        "Download · Ctrl+Enter" => "Baixar · Ctrl+Enter",
        "Adding…" => "Adicionando…",
        "Selected" => "Selecionado",
        "Partly selected" => "Parcialmente selecionado",
        "Not selected" => "Não selecionado",
        "Change folder or start for this item" => "Alterar pasta ou início deste item",
        "Custom" => "Personalizado",
        "Options" => "Opções",
        "Choose a folder for this item" => "Escolher uma pasta para este item",
        "Reset" => "Redefinir",
        "Free space unknown" => "Espaço livre desconhecido",
        "Checking space…" => "Verificando espaço…",
        "Free space unavailable" => "Espaço livre indisponível",
        "Getting the file list… Download now to choose files later." => "Obtendo lista de arquivos… Baixe agora para escolher depois.",
        "Getting the file list…" => "Obtendo lista de arquivos…",
        "Torrent files" => "Arquivos do torrent",
        "1 item" => "1 item",

        // Settings
        "Settings" => "Configurações",
        "General" => "Geral",
        "Language" => "Idioma",
        "Automatic follows rustyfiles." => "Automático segue o idioma do rustyfiles.",
        "Automatic" => "Automático",
        "Sort into folders by kind" => "Organizar em pastas por tipo",
        "Group videos, music, archives, programs and documents. Other files stay in the download folder." => "Agrupa vídeos, músicas, compactados, programas e documentos. Os demais ficam na pasta de downloads.",
        "Open the window for links from Windows" => "Abrir janela para links do Windows",
        "Show the Add sheet for magnet links and .torrent files." => "Mostra a janela Adicionar para links magnet e arquivos .torrent.",
        "Offer links from the clipboard" => "Sugerir links da área de transferência",
        "Show a suggestion when you return to the window." => "Mostra uma sugestão ao voltar para a janela.",
        "Start with Windows" => "Iniciar com o Windows",
        "Start the engine in the background when you sign in." => "Inicia o motor em segundo plano ao entrar no Windows.",
        "Connections per file" => "Conexões por arquivo",
        "Use 1–16 connections per web download or 0 for automatic." => "Use de 1 a 16 conexões por download web ou 0 para automático.",
        "Set downloads at once, download and upload limits, and slow mode speeds." => "Defina downloads simultâneos, limites de download/upload e velocidades do modo lento.",
        "Use the slower pair of limits. Press Ctrl+L to switch." => "Usa o par de limites mais lento. Pressione Ctrl+L para alternar.",
        "Torrents" => "Torrents",
        "Ask which files to download" => "Perguntar quais arquivos baixar",
        "Show the file list before downloading. When off, use the suggested files." => "Mostra a lista de arquivos antes de baixar. Desativado, usa os sugeridos.",
        "Seeding ratio" => "Proporção de envio",
        "Stop sharing at this upload-to-download ratio. Use 0 for no ratio limit." => "Para de enviar ao atingir esta proporção. Use 0 para sem limite.",
        "Seeding time" => "Tempo de envio",
        "Minutes after completion. Leave blank for no time limit or enter 0 to stop immediately." => "Minutos após concluir. Deixe em branco para sem limite ou 0 para parar na hora.",
        "Listen port" => "Porta de escuta",
        "Use a port from 1 to 65535. Changes take effect when the engine restarts." => "Use uma porta de 1 a 65535. A mudança vale ao reiniciar o motor.",
        "Find peers without a tracker. Starts only when a torrent is active. Changes take effect when the engine restarts." => "Encontra pares sem rastreador. Inicia apenas com torrent ativo. Vale ao reiniciar o motor.",
        "Local peer discovery" => "Descoberta local de pares",
        "Find peers on your local network. Changes take effect when the engine restarts." => "Encontra pares na sua rede local. Vale ao reiniciar o motor.",
        "Incoming connections" => "Conexões de entrada",
        "Accept incoming peer connections on the listen port. Changes take effect when the engine restarts." => "Aceita conexões de pares na porta de escuta. Vale ao reiniciar o motor.",
        "UPnP port forwarding" => "Redirecionamento de porta UPnP",
        "Ask your router to forward the listen port. Changes take effect when the engine restarts." => "Pede ao roteador para redirecionar a porta de escuta. Vale ao reiniciar o motor.",
        "Open .torrent files and magnet links" => "Abrir arquivos .torrent e links magnet",
        "Register hyperdownload with Windows. Existing default apps stay in place." => "Registra o hyperdownload no Windows. Os apps padrão atuais permanecem.",
        "Registered. Choose hyperdownload in Windows Default apps." => "Registrado. Escolha o hyperdownload em Aplicativos padrão do Windows.",
        "Watching" => "Assistir",
        "Torrent player" => "Reprodutor de torrent",
        "Choose a player for Watch." => "Escolha um reprodutor para Assistir.",
        "Built in" => "Integrado",
        "Preferred player unavailable. Watch will use the built-in player." => "Reprodutor preferido indisponível. Será usado o reprodutor integrado.",
        "No external players found." => "Nenhum reprodutor externo encontrado.",
        "Audio passthrough for mpv" => "Pass-through de áudio para mpv",
        "Send supported audio directly to your receiver." => "Envia áudio compatível diretamente ao receiver.",
        "Subtitle language" => "Idioma das legendas",
        "Enter a language code such as tr or en. The built-in player tries the interface language next." => "Informe um código como pt ou en. O reprodutor integrado tenta o idioma da interface em seguida.",
        "Remember where I stopped" => "Lembrar onde parei",
        "Resume videos in the built-in player." => "Retoma vídeos no reprodutor integrado.",
        "Open web videos in DirectLook" => "Abrir vídeos web no DirectLook",
        "Use DirectLook for completed web downloads. When off, use the Windows default app." => "Usa o DirectLook em downloads web concluídos. Desativado, usa o app padrão do Windows.",
        "Video sites" => "Sites de vídeo",
        "Use yt-dlp" => "Usar yt-dlp",
        "Allow video site downloads through rustyfiles when its video integration is available." => "Permite downloads de sites de vídeo pelo rustyfiles quando a integração estiver disponível.",
        "Browser" => "Navegador",
        "Browser extension" => "Extensão do navegador",
        "Notifications" => "Notificações",
        "Notify when a download starts" => "Notificar ao iniciar um download",
        "Skip links added directly in this window." => "Ignora links adicionados diretamente nesta janela.",
        "Notify when a download finishes" => "Notificar ao concluir um download",
        "Include failed downloads with an option to retry." => "Inclui downloads com falha com opção de repetir.",
        "Only for torrents" => "Apenas para torrents",
        "Keep notifications for web downloads off." => "Mantém notificações de downloads web desativadas.",
        "Show hyperdownload in the notification area" => "Mostrar hyperdownload na área de notificação",
        "Check progress and control downloads with the window closed." => "Acompanhe o progresso e controle downloads com a janela fechada.",
        "About" => "Sobre",
        "hyperdownload licence" => "Licença do hyperdownload",
        "Torrent engine · Apache 2.0" => "Motor torrent · Apache 2.0",
        "Choose" => "Escolher",
        "Edit" => "Editar",
        "Off" => "Desligado",
        "On" => "Ligado",
        "Unlimited downloads" => "Downloads ilimitados",
        "Register" => "Registrar",
        "Add-ons" => "Complementos",
        "Repository" => "Repositório",
        "Licence" => "Licença",
        "Select download folder" => "Selecionar pasta de downloads",
        "Could not open the folder picker." => "Não foi possível abrir o seletor de pastas.",
        "Could not register hyperdownload with Windows." => "Não foi possível registrar o hyperdownload no Windows.",
        "Open Settings → Add-ons in rustyfiles to manage the extension." => "Abra Configurações → Complementos no rustyfiles para gerenciar a extensão.",
        "Use a port from 1 to 65535." => "Use uma porta de 1 a 65535.",
        "Use 1–16 connections or 0 for automatic." => "Use de 1 a 16 conexões ou 0 para automático.",
        "Enter a number of 0 or more." => "Informe um número maior ou igual a 0.",
        "Use a two or three letter language code, such as tr or en." => "Use um código de idioma de 2 ou 3 letras, como pt ou en.",
        _ => en,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_pt_br_from_look_and_override() {
        set_choice(Choice::Auto);
        set_look_language(Some("en"));
        assert!(!is_pt());
        assert_eq!(t("Settings"), "Settings");

        set_look_language(Some("pt-BR"));
        assert!(is_pt());
        assert_eq!(t("Settings"), "Configurações");
        assert_eq!(t("Start with Windows"), "Iniciar com o Windows");

        set_choice(Choice::En);
        assert!(!is_pt());
        assert_eq!(t("Settings"), "Settings");

        set_choice(Choice::PtBr);
        assert!(is_pt());
        assert_eq!(t("Downloading"), "Baixando");

        // Restore default English state for other unit tests
        set_choice(Choice::Auto);
        set_look_language(Some("en"));
    }
}
