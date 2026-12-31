# Legion Power Toggle

App leve e residente em Rust (nativo, sem runtime, ~1 único `.exe`) pra alternar o modo de
energia do notebook (Silencioso / Equilibrado / Desempenho) via `llt` (Legion Toolkit CLI),
com um atalho de teclado global e uma notificação "toast" própria em estilo iOS: cantos
arredondados, sombra suave, leve gradiente de vidro e fade/slide de entrada e saída.

Sem console, sem janela visível, sem precisar abrir pasta nenhuma: fica na bandeja e reage
ao atalho a qualquer momento, inclusive logo após ligar o PC.

## Por que Rust

Pra um daemon que fica residente o tempo todo e precisa acordar instantaneamente num hotkey
global, o ideal é: binário nativo, sem GC, sem runtime pra inicializar, consumo de RAM na
casa de poucos MB e footprint em disco de algumas centenas de KB. Rust com bindings diretos
pro Win32 (via `windows-sys`, sem nenhuma dependência pesada) entrega exatamente isso — daí a
escolha, em vez de Go (runtime + GC maior) ou Python (interpretador inteiro residente).

## Funcionalidades

- **Atalho global** (padrão `Ctrl+Alt+P`, configurável) — funciona em qualquer lugar do
  Windows, inclusive com outro programa em foco.
- **Toast customizado**, desenhado à mão em ARGB pré-multiplicado (sem GDI+, sem imagens
  externas): sombra com blur aproximado, cantos arredondados, borda de vidro, bolinha de
  destaque colorida por modo, animação de entrada/saída suave.
- **Ícone na bandeja** que reflete o modo atual (cor muda: azul = silencioso, verde =
  equilibrado, laranja = desempenho), com menu de contexto pra selecionar o modo direto,
  ligar/desligar o início automático, ou sair.
- **Instância única**: se você rodar o `.exe` de novo (ex.: um atalho fixado na barra de
  tarefas), ele simplesmente manda um "alterna agora" pra instância já em execução, em vez
  de abrir duplicado.
- **Início automático com o Windows**, sem precisar deixar nenhuma pasta aberta ou clicar em
  executável — uma vez instalado, é só apertar o atalho.

## 1. Compilando

Você vai precisar do Rust instalado na sua máquina Windows (o build precisa rodar no Windows
por causa das bibliotecas do sistema — `user32`, `gdi32`, `shell32`):

1. Instale o Rust: https://rustup.rs (aceite as opções padrão; ele já traz o MSVC linker).
2. Abra um terminal na pasta do projeto e rode:

   ```powershell
   cargo build --release
   ```

3. O executável final fica em `target\release\legion-power-toggle.exe` — sozinho, sem DLLs
   extras pra copiar junto.

## 2. Instalando

Com o PowerShell na pasta do projeto:

```powershell
.\install.ps1
```

Isso compila (se precisar), copia o `.exe` pra `%LOCALAPPDATA%\LegionPowerToggle\`, registra
o início automático no Registro (`HKCU\...\Run`) e já inicia o app. Pra desinstalar tudo:

```powershell
.\uninstall.ps1
```

> Se preferir fazer manualmente: copie o `.exe` pra onde quiser e ative "Iniciar com o
> Windows" pelo próprio menu da bandeja (botão direito no ícone).

## 3. Configuração

Na primeira execução, o app cria `%APPDATA%\LegionPowerToggle\config.txt`:

```ini
hotkey_mods=ctrl+alt
hotkey_key=P
llt_path=llt
llt_gui_path=
```

- `hotkey_mods`: combine com `+` — `ctrl`, `alt`, `shift`, `win`.
- `hotkey_key`: uma letra (`P`) ou uma tecla de função (`F13`, `SPACE`, etc.).
- `llt_path`: deixe `llt` se o Legion Toolkit CLI já estiver no PATH, ou coloque o caminho
  completo do `.exe` (ex.: `C:\Program Files\Lenovo\LegionToolkit\LenovoLegionToolkit.CLI.exe`).
- `llt_gui_path`: caminho do `Lenovo Legion Toolkit.exe` (a GUI) — usado pra reabri-lo
  automaticamente quando uma troca de modo falha por ele não estar aberto. Deixe vazio pra
  usar o padrão `C:\Program Files\LenovoLegionToolkit\Lenovo Legion Toolkit.exe`.

Edite o arquivo e reinicie o app (feche pelo menu da bandeja e abra de novo) pra aplicar.

## 4. Quando o Legion Toolkit não está aberto

O modo de energia é aplicado pelo Legion Toolkit (a GUI). Se ele estiver fechado quando você
apertar o atalho, o app:

1. Tenta trocar normalmente e **confirma a troca** lendo o modo de volta;
2. Se não confirmar, **reabre a GUI do Legion Toolkit**, espera ele inicializar (~4s) e tenta
   de novo uma vez;
3. Se mesmo assim falhar, mostra um **toast de erro** (bolinha vermelha) em vez de mentir que
   trocou, e o ícone da bandeja volta a refletir o modo real.

A janela do LLT pode abrir visível nessa ressuscitação — daí em diante ela fica minimizada na
bandeja (se essa for sua configuração dentro do LLT). Pra minimizar a ocorrência, vale ativar
"Iniciar com o Windows" nas configurações do próprio Legion Toolkit.

## 5. Se o `llt` precisar de privilégios de administrador

Algumas instalações do Legion Toolkit exigem elevação pra trocar o modo de energia. Como o
início automático padrão (`HKCU\...\Run`) roda sem elevação, se o toggle não estiver
funcionando, troque por uma Tarefa Agendada com "Executar com privilégios mais altos":

```powershell
$acao    = New-ScheduledTaskAction -Execute "$env:LOCALAPPDATA\LegionPowerToggle\legion-power-toggle.exe"
$gatilho = New-ScheduledTaskTrigger -AtLogOn
$config  = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
Register-ScheduledTask -TaskName "LegionPowerToggle" -Action $acao -Trigger $gatilho `
    -Settings $config -RunLevel Highest -Force
```

Depois disso, desative o início automático pelo menu da bandeja (pra não abrir duas vezes) e
reinicie a sessão uma vez.

## 6. Uso do dia a dia

- **`Ctrl+Alt+P`** (ou o que você configurar): alterna Silencioso → Equilibrado → Desempenho
  → Silencioso, mostrando o toast.
- **Clique esquerdo no ícone da bandeja**: mesma coisa que o atalho.
- **Clique direito**: escolhe um modo específico, abre a personalização do toast, liga/desliga
  o início automático, ou sai.

### Personalizando o toast

Botão direito no ícone da bandeja → **Personalizar toast...** abre um painel com pré-visualização
ao vivo: tema (Escuro, Claro, Noite ou uma cor sua), formato, opacidade, desfoque,
refração, sombra, posição na tela e duração. **Testar** mostra o toast sem salvar, **Salvar**
(ou Enter) grava no `config.txt`, e o X ou Esc fecha descartando.

### Argumentos de linha de comando (pra ir direto num modo)

O `.exe` aceita um argumento opcional — útil pra criar atalhos/hotkeys separados por modo
(pelo Gerenciador de Tarefas do Windows, AutoHotkey, PowerToys Keyboard Manager, etc.), em
vez de só alternar:

```powershell
legion-power-toggle.exe --toggle        # alterna (mesmo comportamento do hotkey padrão)
legion-power-toggle.exe --quiet         # vai direto pro Silencioso
legion-power-toggle.exe --balance       # vai direto pro Equilibrado
legion-power-toggle.exe --performance   # vai direto pro Desempenho
lpt -r                                  # recria o ícone da bandeja (o mesmo que --repair-tray)
```

Rodar o `.exe` com um desses argumentos nunca abre uma segunda instância: se o app já está
residente, o comando é só encaminhado pra ele (instantâneo); se não está, ele inicia e já
aplica o modo pedido.

## Personalizando a aparência

Tudo que dá forma ao toast está no topo de `src/toast.rs` — tamanho do cartão, raio dos
cantos, intensidade/raio do blur da sombra, cores de cada modo (em `src/power.rs`,
`cor_destaque`), tempos de fade/slide. É só ajustar as constantes e rodar `cargo build
--release` de novo.

## Estrutura do projeto

```
src/
  main.rs    janela oculta, hotkey, bandeja, menu de contexto, orquestração
  power.rs   chamadas ao llt (CreateProcess invisível), ciclo de modos
  toast.rs   renderização do toast (canvas ARGB manual) + animação + ícone da bandeja
  config.rs  config.txt e início automático (Registro do Windows)
```

## Limitações conhecidas

- Sem escala por DPI (o toast tem tamanho fixo em pixels — em monitores com escala muito
  alta ele fica proporcionalmente menor).
