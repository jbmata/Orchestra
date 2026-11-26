using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Documents;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Effects;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;
using System.Windows.Threading;
using Microsoft.Win32;

// Overleaf-style Visual + Code LaTeX document editor with non-blocking automatic PDF preview.
// The Rust CLI (`orchestra latex`) owns LaTeX compilation; Orchestra-PdfRenderer renders PDF pages.
internal sealed class LatexEditorView : Grid
{
    private const string Template =
        "\\documentclass[11pt,a4paper]{article}\n" +
        "\\usepackage[utf8]{inputenc}\n" +
        "\\usepackage[T1]{fontenc}\n" +
        "\\title{Mi documento}\n" +
        "\\author{}\n" +
        "\\date{}\n" +
        "\\begin{document}\n" +
        "\\maketitle\n" +
        "\\section{Introducción}\n" +
        "Escribe aquí tu documento directamente en modo Visual o cambia a Código LaTeX en cualquier momento.\n\n" +
        "\\[ E = mc^2 \\]\n" +
        "\\end{document}\n";

    private readonly Func<string> projectFolder;
    private readonly Func<string> orchestraExe;
    private readonly Action manualCompile;

    // Mode switcher & toolbar
    private readonly Button visualModeBtn;
    private readonly Button codeModeBtn;
    private readonly CheckBox autoCompileCheck;
    private readonly TextBlock fileLabel;
    private readonly List<Button> documentActions = new List<Button>();
    private readonly Button cancelButton;

    // Left pane: Visual editor + Code editor
    private readonly Grid visualHost;
    private readonly Border formatToolbar;
    private readonly Border docMetaCard;
    private readonly TextBox titleBox;
    private readonly TextBox authorBox;
    private readonly TextBox dateBox;
    private readonly RichTextBox visualEditor;
    private readonly TextBox source;

    // Right pane: Live PDF preview + collapsible diagnostics
    private readonly Ellipse statusDot;
    private readonly TextBlock previewLabel;
    private readonly Button zoomOutBtn;
    private readonly Button zoomFitBtn;
    private readonly Button zoomInBtn;
    private readonly Button previousPage;
    private readonly Button nextPage;
    private readonly Button errorsToggleBtn;
    private readonly Button openPdf;
    private readonly ScrollViewer pdfScroll;
    private readonly Border paperFrame;
    private readonly Image preview;
    private readonly TextBlock emptyPreviewHint;
    private readonly RowDefinition diagnosticsRow;
    private readonly TabControl bottomTabs;
    private readonly ListBox diagnostics;
    private readonly TextBox log;

    // Document & view state
    private LatexDocumentCodec.ParsedDocument parsedMeta;
    private bool isVisualMode = true;
    private bool includeMakeTitle = true;
    private bool syncing;
    private bool codeChangedSinceVisual;
    private bool diagnosticsOpen;
    private bool diagnosticsPinnedByUser;
    private int zoomPercent; // 0 = Fit to width
    private string savedText = Template;
    private string compiledText;
    private string pdfPath;
    private uint pageCount;
    private uint pageIndex;
    private bool rendering;
    private bool busy;

    // Non-blocking auto-compile state
    private readonly DispatcherTimer autoTimer;
    private readonly string liveSessionId;
    private readonly List<string> createdLiveDirs = new List<string>();
    private int autoCompileDelayMs = 950;
    private bool liveCompiling;
    private bool liveCompileQueued;
    private bool liveCancelled;
    private bool disposed;
    private ProcessJob liveJob;
    private Process liveProcess;
    private Task liveCompileTask = Task.FromResult(0);

    internal string DocumentPath { get; private set; }
    internal bool IsVisualMode { get { return isVisualMode; } }
    internal bool AutoCompileEnabled
    {
        get { return autoCompileCheck.IsChecked == true; }
        set { autoCompileCheck.IsChecked = value; if (!value) autoTimer.Stop(); }
    }
    internal int AutoCompileDelayMs
    {
        get { return autoCompileDelayMs; }
        set { autoCompileDelayMs = Math.Max(50, value); autoTimer.Interval = TimeSpan.FromMilliseconds(autoCompileDelayMs); }
    }
    internal string SourceText
    {
        get { return source.Text; }
        set
        {
            syncing = true;
            try {
                source.Text = value ?? "";
                RebuildVisualFromSource();
                codeChangedSinceVisual = false;
            } finally { syncing = false; }
            UpdateLabels();
        }
    }
    internal string VisualTitle
    {
        get { return titleBox.Text; }
        set { titleBox.Text = value ?? ""; }
    }
    internal string VisualText
    {
        get { return new TextRange(visualEditor.Document.ContentStart, visualEditor.Document.ContentEnd).Text; }
    }
    internal bool IsDirty { get { return source.Text != savedText; } }
    internal bool HasPreview { get { return preview.Source != null; } }
    internal string CompilationLog { get { return log.Text; } }
    internal uint PageCount { get { return pageCount; } }
    internal bool IsLiveCompiling { get { return liveCompiling; } }

    internal LatexEditorView(Func<string> folder, Func<string> cliExecutable, Action compile, Action cancel)
    {
        projectFolder = folder;
        orchestraExe = cliExecutable;
        manualCompile = compile;
        liveSessionId = Guid.NewGuid().ToString("N").Substring(0, 8);

        autoTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(autoCompileDelayMs) };
        autoTimer.Tick += delegate {
            autoTimer.Stop();
            TriggerLiveCompileNow();
        };

        Background = Brushes.White;
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        // ================= TOP DOCUMENT TOOLBAR =================
        var toolbarBorder = new Border {
            Background = Brush("#FAFAFA"),
            BorderBrush = Brush("#E4E4E7"),
            BorderThickness = new Thickness(0, 0, 0, 1),
            Padding = new Thickness(14, 7, 14, 7)
        };
        var toolbar = new DockPanel { LastChildFill = true };

        // Left: Overleaf-style Visual | Código segmented pill + file buttons
        var leftActions = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };

        var modePill = new Border {
            Background = Brush("#ECECF0"),
            CornerRadius = new CornerRadius(6),
            Padding = new Thickness(2),
            Margin = new Thickness(0, 0, 12, 0),
            VerticalAlignment = VerticalAlignment.Center
        };
        var modeStack = new StackPanel { Orientation = Orientation.Horizontal };
        visualModeBtn = CreateSegmentButton("Visual", true, delegate { SetEditorMode(true); });
        codeModeBtn = CreateSegmentButton("Código", false, delegate { SetEditorMode(false); });
        modeStack.Children.Add(visualModeBtn);
        modeStack.Children.Add(codeModeBtn);
        modePill.Child = modeStack;
        leftActions.Children.Add(modePill);

        leftActions.Children.Add(DocumentButton("Nuevo", delegate { if (ConfirmClose()) NewDocument(); }));
        leftActions.Children.Add(DocumentButton("Abrir…", OpenDialog));
        leftActions.Children.Add(DocumentButton("Guardar", delegate { SaveDocument(false); }));
        leftActions.Children.Add(DocumentButton("Guardar como…", delegate { SaveDocument(true); }));

        DockPanel.SetDock(leftActions, Dock.Left);
        toolbar.Children.Add(leftActions);

        // Right: Auto toggle + Compilar PDF + Detener
        var rightActions = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        autoCompileCheck = new CheckBox {
            Content = "Auto",
            IsChecked = true,
            FontSize = 11.5,
            Foreground = Brush("#3F3F46"),
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(8, 0, 10, 0),
            ToolTip = "Compila y actualiza el PDF automáticamente mientras escribes (estilo Overleaf)."
        };
        autoCompileCheck.Checked += delegate { ScheduleAutoCompile(); };
        autoCompileCheck.Unchecked += delegate { autoTimer.Stop(); };
        rightActions.Children.Add(autoCompileCheck);

        var compileBtn = DocumentButton("Compilar PDF", delegate {
            CancelLiveCompile();
            manualCompile();
        });
        compileBtn.SetResourceReference(FrameworkElement.StyleProperty, "PrimaryButton");
        compileBtn.Padding = new Thickness(11, 5, 11, 5);
        compileBtn.FontSize = 11.5;
        rightActions.Children.Add(compileBtn);

        cancelButton = Button("Detener", delegate {
            CancelLiveCompile();
            cancel();
        });
        cancelButton.IsEnabled = false;
        cancelButton.Visibility = Visibility.Collapsed;
        rightActions.Children.Add(cancelButton);

        DockPanel.SetDock(rightActions, Dock.Right);
        toolbar.Children.Add(rightActions);

        fileLabel = new TextBlock {
            FontSize = 11.5, Foreground = Brush("#71717A"),
            TextTrimming = TextTrimming.CharacterEllipsis,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(10, 0, 10, 0)
        };
        toolbar.Children.Add(fileLabel);

        toolbarBorder.Child = toolbar;
        Children.Add(toolbarBorder);

        // ================= SPLIT WORKSPACE (EDITOR | PDF) =================
        var columns = new Grid();
        columns.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star), MinWidth = 260 });
        columns.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(5) });
        columns.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star), MinWidth = 260 });

        var leftHost = new Grid { Background = Brushes.White };

        // --- Visual Mode Panel ---
        visualHost = new Grid { Background = Brushes.White };
        visualHost.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        visualHost.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        formatToolbar = new Border {
            Background = Brushes.White,
            BorderBrush = Brush("#E4E4E7"),
            BorderThickness = new Thickness(0, 0, 0, 1),
            Padding = new Thickness(12, 4, 12, 4)
        };
        var fmtPanel = new WrapPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        fmtPanel.Children.Add(FormatButton("Título", "Mostrar u ocultar cabecera de título/autor", delegate { ToggleMetaHeader(); }));
        fmtPanel.Children.Add(FormatSeparator());
        fmtPanel.Children.Add(FormatButton("H1", "Sección (\\section)", delegate { ApplyFormatting("h1"); }));
        fmtPanel.Children.Add(FormatButton("H2", "Subsección (\\subsection)", delegate { ApplyFormatting("h2"); }));
        fmtPanel.Children.Add(FormatButton("H3", "Subsubsección (\\subsubsection)", delegate { ApplyFormatting("h3"); }));
        fmtPanel.Children.Add(FormatButton("P", "Párrafo normal", delegate { ApplyFormatting("p"); }));
        fmtPanel.Children.Add(FormatSeparator());
        var boldBtn = FormatButton("B", "Negrita (Ctrl+B)", delegate { ApplyFormatting("bold"); });
        boldBtn.FontWeight = FontWeights.Bold;
        fmtPanel.Children.Add(boldBtn);
        var italicBtn = FormatButton("I", "Cursiva (Ctrl+I)", delegate { ApplyFormatting("italic"); });
        italicBtn.FontStyle = FontStyles.Italic;
        fmtPanel.Children.Add(italicBtn);
        var underBtn = FormatButton("U", "Subrayado (Ctrl+U)", delegate { ApplyFormatting("underline"); });
        fmtPanel.Children.Add(underBtn);
        fmtPanel.Children.Add(FormatButton("</>", "Código en línea (\\texttt)", delegate { ApplyFormatting("code"); }));
        fmtPanel.Children.Add(FormatSeparator());
        fmtPanel.Children.Add(FormatButton("•", "Lista con viñetas (itemize)", delegate { ApplyFormatting("bullets"); }));
        fmtPanel.Children.Add(FormatButton("1.", "Lista numerada (enumerate)", delegate { ApplyFormatting("numbers"); }));
        fmtPanel.Children.Add(FormatSeparator());
        fmtPanel.Children.Add(FormatButton("∑", "Insertar fórmula centrada (\\[ ... \\])", delegate { ApplyFormatting("math"); }));
        fmtPanel.Children.Add(FormatButton("TeX", "Insertar bloque de código LaTeX", delegate { ApplyFormatting("raw"); }));
        formatToolbar.Child = fmtPanel;
        visualHost.Children.Add(formatToolbar);

        var visualScroll = new ScrollViewer {
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            Background = Brushes.White
        };
        var paperStack = new StackPanel { MaxWidth = 760, Margin = new Thickness(28, 22, 28, 36) };

        // Document title/author/date card (editable without LaTeX syntax)
        docMetaCard = new Border {
            BorderBrush = Brush("#E4E4E7"),
            BorderThickness = new Thickness(0, 0, 0, 1),
            Padding = new Thickness(0, 0, 0, 12),
            Margin = new Thickness(0, 0, 0, 16)
        };
        var metaStack = new StackPanel();
        titleBox = CreateBorderlessInput("Título del documento", 22, FontWeights.SemiBold, Brush("#09090B"));
        titleBox.TextChanged += delegate { OnVisualEdited(); };
        metaStack.Children.Add(titleBox);

        var subMeta = new Grid { Margin = new Thickness(0, 6, 0, 0) };
        subMeta.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        subMeta.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(140) });
        authorBox = CreateBorderlessInput("Autor (opcional)", 12.5, FontWeights.Normal, Brush("#52525B"));
        authorBox.TextChanged += delegate { OnVisualEdited(); };
        dateBox = CreateBorderlessInput("Fecha (opcional)", 12.5, FontWeights.Normal, Brush("#71717A"));
        dateBox.HorizontalContentAlignment = HorizontalAlignment.Right;
        dateBox.TextChanged += delegate { OnVisualEdited(); };
        Grid.SetColumn(dateBox, 1);
        subMeta.Children.Add(authorBox);
        subMeta.Children.Add(dateBox);
        metaStack.Children.Add(subMeta);
        docMetaCard.Child = metaStack;
        paperStack.Children.Add(docMetaCard);

        visualEditor = new RichTextBox {
            BorderThickness = new Thickness(0),
            Background = Brushes.White,
            Foreground = Brush("#18181B"),
            FontFamily = new FontFamily("Segoe UI"),
            FontSize = 14,
            AcceptsReturn = true,
            AcceptsTab = true,
            IsUndoEnabled = true,
            MinHeight = 360,
            VerticalScrollBarVisibility = ScrollBarVisibility.Disabled
        };
        visualEditor.TextChanged += delegate { OnVisualEdited(); };
        visualEditor.PreviewKeyDown += OnEditorKeyDown;
        System.Windows.Automation.AutomationProperties.SetName(visualEditor, "Editor visual de documento");
        paperStack.Children.Add(visualEditor);

        visualScroll.Content = paperStack;
        Grid.SetRow(visualScroll, 1);
        visualHost.Children.Add(visualScroll);
        leftHost.Children.Add(visualHost);

        // --- Code Mode Panel ---
        source = new TextBox {
            Text = Template,
            AcceptsReturn = true,
            AcceptsTab = true,
            FontFamily = new FontFamily("Consolas"),
            FontSize = 13,
            Padding = new Thickness(16),
            BorderThickness = new Thickness(0),
            Background = Brushes.White,
            Foreground = Brush("#18181B"),
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Auto,
            IsUndoEnabled = true,
            Visibility = Visibility.Collapsed
        };
        source.TextChanged += delegate { OnCodeEdited(); };
        source.PreviewKeyDown += OnEditorKeyDown;
        System.Windows.Automation.AutomationProperties.SetName(source, "Código LaTeX");
        leftHost.Children.Add(source);

        columns.Children.Add(leftHost);

        var splitter = new GridSplitter {
            Width = 5, HorizontalAlignment = HorizontalAlignment.Stretch, Background = Brush("#E4E4E7")
        };
        Grid.SetColumn(splitter, 1);
        columns.Children.Add(splitter);

        // ================= RIGHT PANE: LIVE PDF PREVIEW =================
        var right = new Grid { Background = Brush("#EAEAEF") };
        right.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        right.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        diagnosticsRow = new RowDefinition { Height = new GridLength(0) };
        right.RowDefinitions.Add(diagnosticsRow);

        var pdfToolbarBorder = new Border {
            Background = Brush("#FAFAFA"),
            BorderBrush = Brush("#E4E4E7"),
            BorderThickness = new Thickness(0, 0, 0, 1),
            Padding = new Thickness(12, 6, 12, 6)
        };
        var pdfToolbar = new DockPanel();

        var pageActions = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        zoomOutBtn = SmallButton("−", "Alejar", delegate { AdjustZoom(-25); });
        zoomFitBtn = SmallButton("Ajustar", "Ajustar al ancho", delegate { SetZoom(0); });
        zoomInBtn = SmallButton("+", "Acercar", delegate { AdjustZoom(25); });
        pageActions.Children.Add(zoomOutBtn);
        pageActions.Children.Add(zoomFitBtn);
        pageActions.Children.Add(zoomInBtn);
        pageActions.Children.Add(FormatSeparator());

        previousPage = SmallButton("‹", "Página anterior", delegate { if (pageIndex > 0) RenderPage(pageIndex - 1); });
        nextPage = SmallButton("›", "Página siguiente", delegate { if (pageIndex + 1 < pageCount) RenderPage(pageIndex + 1); });
        pageActions.Children.Add(previousPage);
        pageActions.Children.Add(nextPage);
        pageActions.Children.Add(FormatSeparator());

        errorsToggleBtn = SmallButton("Registro", "Mostrar u ocultar errores y registro de compilación", delegate {
            diagnosticsPinnedByUser = !diagnosticsOpen;
            SetDiagnosticsVisible(!diagnosticsOpen);
        });
        pageActions.Children.Add(errorsToggleBtn);

        openPdf = SmallButton("Abrir PDF", "Abrir PDF en el visor externo", delegate {
            if (pdfPath != null && File.Exists(pdfPath)) {
                Process.Start(new ProcessStartInfo(pdfPath) { UseShellExecute = true });
            }
        });
        pageActions.Children.Add(openPdf);

        DockPanel.SetDock(pageActions, Dock.Right);
        pdfToolbar.Children.Add(pageActions);

        var statusStack = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        statusDot = new Ellipse {
            Width = 7, Height = 7, Fill = Brush("#A1A1AA"),
            VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 7, 0)
        };
        previewLabel = new TextBlock {
            FontSize = 11.5, Foreground = Brush("#52525B"),
            VerticalAlignment = VerticalAlignment.Center, TextTrimming = TextTrimming.CharacterEllipsis
        };
        statusStack.Children.Add(statusDot);
        statusStack.Children.Add(previewLabel);
        pdfToolbar.Children.Add(statusStack);
        pdfToolbarBorder.Child = pdfToolbar;
        right.Children.Add(pdfToolbarBorder);

        // Paper viewport
        var viewportGrid = new Grid();
        preview = new Image {
            Stretch = Stretch.Uniform,
            VerticalAlignment = VerticalAlignment.Top,
            HorizontalAlignment = HorizontalAlignment.Center
        };
        RenderOptions.SetBitmapScalingMode(preview, BitmapScalingMode.HighQuality);

        paperFrame = new Border {
            Background = Brushes.White,
            BorderBrush = Brush("#D4D4D8"),
            BorderThickness = new Thickness(1),
            Margin = new Thickness(18),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Top,
            Visibility = Visibility.Collapsed,
            Effect = new DropShadowEffect {
                Color = Colors.Black, BlurRadius = 14, ShadowDepth = 2, Opacity = 0.08, Direction = 270
            },
            Child = preview
        };

        pdfScroll = new ScrollViewer {
            Content = paperFrame,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Auto
        };
        viewportGrid.Children.Add(pdfScroll);

        emptyPreviewHint = new TextBlock {
            Text = "Vista previa automática\n\nEmpieza a escribir en Visual o Código y el PDF aparecerá aquí.",
            FontSize = 12.5,
            Foreground = Brush("#71717A"),
            TextAlignment = TextAlignment.Center,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(24)
        };
        viewportGrid.Children.Add(emptyPreviewHint);
        Grid.SetRow(viewportGrid, 1);
        right.Children.Add(viewportGrid);

        // Collapsible diagnostics & compilation log drawer
        bottomTabs = new TabControl {
            BorderBrush = Brush("#D4D4D8"),
            BorderThickness = new Thickness(0, 1, 0, 0),
            Background = Brushes.White
        };
        diagnostics = new ListBox { FontFamily = new FontFamily("Consolas"), FontSize = 11.5, BorderThickness = new Thickness(0) };
        diagnostics.SelectionChanged += delegate {
            var diagnostic = diagnostics.SelectedItem as EditorDiagnostic;
            if (diagnostic != null && diagnostic.Line > 0 && diagnostic.Line <= source.LineCount) {
                SetEditorMode(false);
                source.Focus();
                source.CaretIndex = source.GetCharacterIndexFromLineIndex(diagnostic.Line - 1);
                source.ScrollToLine(diagnostic.Line - 1);
            }
        };
        log = new TextBox {
            IsReadOnly = true, AcceptsReturn = true, TextWrapping = TextWrapping.NoWrap,
            FontFamily = new FontFamily("Consolas"), FontSize = 11,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Auto,
            BorderThickness = new Thickness(0)
        };
        bottomTabs.Items.Add(new TabItem { Header = "Errores y avisos", Content = diagnostics });
        bottomTabs.Items.Add(new TabItem { Header = "Compilación", Content = log });
        Grid.SetRow(bottomTabs, 2);
        right.Children.Add(bottomTabs);

        Grid.SetColumn(right, 2);
        columns.Children.Add(right);
        SetRow(columns, 1);
        Children.Add(columns);

        // Initial parse into Visual mode
        syncing = true;
        try { RebuildVisualFromSource(); } finally { syncing = false; }
        SetEditorMode(true);
        UpdateLabels();
    }

    // ================= MODE SWITCHING & FORMATTING =================

    internal void SetEditorMode(bool visual)
    {
        if (visual && codeChangedSinceVisual) {
            syncing = true;
            try {
                RebuildVisualFromSource();
                codeChangedSinceVisual = false;
            } finally { syncing = false; }
        }
        isVisualMode = visual;
        visualHost.Visibility = visual ? Visibility.Visible : Visibility.Collapsed;
        source.Visibility = visual ? Visibility.Collapsed : Visibility.Visible;
        StyleSegmentButton(visualModeBtn, visual);
        StyleSegmentButton(codeModeBtn, !visual);
    }

    private void RebuildVisualFromSource()
    {
        parsedMeta = LatexDocumentCodec.ParseLatex(source.Text);
        includeMakeTitle = parsedMeta.HasMakeTitle || !String.IsNullOrWhiteSpace(parsedMeta.Title);
        titleBox.Text = parsedMeta.Title ?? "";
        authorBox.Text = parsedMeta.Author ?? "";
        dateBox.Text = parsedMeta.Date ?? "";
        docMetaCard.Visibility = includeMakeTitle ? Visibility.Visible : Visibility.Collapsed;
        visualEditor.Document = LatexDocumentCodec.BuildFlowDocument(parsedMeta);
    }

    private void OnVisualEdited()
    {
        if (syncing) return;
        syncing = true;
        try {
            source.Text = LatexDocumentCodec.SerializeFlowDocument(
                visualEditor.Document, parsedMeta, titleBox.Text, authorBox.Text, dateBox.Text, includeMakeTitle);
            codeChangedSinceVisual = false;
        } finally { syncing = false; }
        UpdateLabels();
        ScheduleAutoCompile();
    }

    private void OnCodeEdited()
    {
        if (syncing) return;
        codeChangedSinceVisual = true;
        UpdateLabels();
        ScheduleAutoCompile();
    }

    private void OnEditorKeyDown(object sender, KeyEventArgs e)
    {
        if ((Keyboard.Modifiers & ModifierKeys.Control) == ModifierKeys.Control && e.Key == Key.S) {
            e.Handled = true;
            if (SaveDocument(false) && AutoCompileEnabled) TriggerLiveCompileNow();
        }
    }

    private void ToggleMetaHeader()
    {
        includeMakeTitle = !includeMakeTitle;
        docMetaCard.Visibility = includeMakeTitle ? Visibility.Visible : Visibility.Collapsed;
        if (includeMakeTitle) titleBox.Focus();
        OnVisualEdited();
    }

    internal void ApplyFormatting(string command)
    {
        if (!isVisualMode) SetEditorMode(true);
        visualEditor.Focus();

        if (command == "bold") { EditingCommands.ToggleBold.Execute(null, visualEditor); return; }
        if (command == "italic") { EditingCommands.ToggleItalic.Execute(null, visualEditor); return; }
        if (command == "underline") { EditingCommands.ToggleUnderline.Execute(null, visualEditor); return; }
        if (command == "bullets") { EditingCommands.ToggleBullets.Execute(null, visualEditor); return; }
        if (command == "numbers") { EditingCommands.ToggleNumbering.Execute(null, visualEditor); return; }

        if (command == "code") {
            var sel = visualEditor.Selection;
            if (!sel.IsEmpty) {
                string txt = sel.Text;
                sel.Text = "";
                var run = new Run(txt) {
                    Tag = "inline-code",
                    FontFamily = new FontFamily("Consolas"),
                    Background = Brush("#F4F4F5")
                };
                InsertInlineAtCaret(run);
            } else {
                var run = new Run("código") {
                    Tag = "inline-code",
                    FontFamily = new FontFamily("Consolas"),
                    Background = Brush("#F4F4F5")
                };
                InsertInlineAtCaret(run);
            }
            OnVisualEdited();
            return;
        }

        if (command == "math" || command == "raw") {
            string selected = visualEditor.Selection.IsEmpty ? "" : visualEditor.Selection.Text.Trim();
            if (!visualEditor.Selection.IsEmpty) visualEditor.Selection.Text = "";
            Paragraph newBlock = command == "math"
                ? LatexDocumentCodec.CreateMathParagraph(selected.Length > 0 ? selected : "E = mc^2")
                : LatexDocumentCodec.CreateRawLatexParagraph(selected.Length > 0 ? selected : "% Código LaTeX");
            InsertBlockAfterCurrent(newBlock);
            visualEditor.CaretPosition = newBlock.ContentEnd;
            OnVisualEdited();
            return;
        }

        Paragraph p = visualEditor.CaretPosition.Paragraph;
        if (p == null) {
            p = LatexDocumentCodec.CreateStyledParagraph(LatexDocumentCodec.BlockKind.Paragraph, "");
            visualEditor.Document.Blocks.Add(p);
        }
        if (command == "h1") LatexDocumentCodec.ApplyBlockKindStyle(p, LatexDocumentCodec.BlockKind.Heading1, false);
        else if (command == "h2") LatexDocumentCodec.ApplyBlockKindStyle(p, LatexDocumentCodec.BlockKind.Heading2, false);
        else if (command == "h3") LatexDocumentCodec.ApplyBlockKindStyle(p, LatexDocumentCodec.BlockKind.Heading3, false);
        else LatexDocumentCodec.ApplyBlockKindStyle(p, LatexDocumentCodec.BlockKind.Paragraph, false);
        OnVisualEdited();
    }

    private void InsertInlineAtCaret(Run run)
    {
        var caret = visualEditor.CaretPosition;
        var p = caret.Paragraph;
        if (p == null) {
            p = LatexDocumentCodec.CreateStyledParagraph(LatexDocumentCodec.BlockKind.Paragraph, "");
            visualEditor.Document.Blocks.Add(p);
            p.Inlines.Add(run);
        } else {
            var currentRun = caret.Parent as Run;
            if (currentRun != null) {
                var after = caret.GetTextInRun(LogicalDirection.Forward);
                var before = caret.GetTextInRun(LogicalDirection.Backward);
                currentRun.Text = before;
                p.Inlines.InsertAfter(currentRun, run);
                if (!String.IsNullOrEmpty(after)) p.Inlines.InsertAfter(run, new Run(after));
            } else {
                p.Inlines.Add(run);
            }
        }
        visualEditor.CaretPosition = run.ContentEnd;
    }

    private void InsertBlockAfterCurrent(Block block)
    {
        Block current = visualEditor.CaretPosition.Paragraph;
        while (current != null && !(current.Parent is FlowDocument)) current = current.Parent as Block;
        if (current != null && current.Parent is FlowDocument) visualEditor.Document.Blocks.InsertAfter(current, block);
        else visualEditor.Document.Blocks.Add(block);
    }

    // ================= AUTO-COMPILE (OVERLEAF LIVE PREVIEW) =================

    internal void OnActivated()
    {
        if (AutoCompileEnabled && pageCount == 0 && !busy && !liveCompiling) {
            ScheduleAutoCompile();
        }
    }

    private void ScheduleAutoCompile()
    {
        if (disposed || !AutoCompileEnabled || Visibility != Visibility.Visible) return;
        autoTimer.Stop();
        autoTimer.Start();
    }

    internal void TriggerLiveCompileNow()
    {
        if (disposed || busy || Visibility != Visibility.Visible) return;
        if (liveCompiling) {
            liveCompileQueued = true;
            return;
        }
        string snapshot = SourceText;
        if (String.IsNullOrWhiteSpace(snapshot)) return;
        if (snapshot == compiledText && pageCount > 0) return;
        liveCompileTask = RunLiveCompileAsync(snapshot);
    }

    internal async Task WaitForLiveCompileAsync()
    {
        if (autoTimer.IsEnabled) {
            autoTimer.Stop();
            TriggerLiveCompileNow();
        }
        await liveCompileTask;
        if (AutoCompileEnabled && !busy && !disposed && SourceText != compiledText) {
            autoTimer.Stop();
            TriggerLiveCompileNow();
            await liveCompileTask;
        }
    }

    internal void CancelLiveCompile()
    {
        autoTimer.Stop();
        liveCompileQueued = false;
        liveCancelled = true;
        try { if (liveJob != null) liveJob.Terminate(); } catch { }
        try { if (liveProcess != null && !liveProcess.HasExited) liveProcess.Kill(); } catch { }
    }

    internal void DisposeLiveCompile()
    {
        disposed = true;
        CancelLiveCompile();
        foreach (string dir in createdLiveDirs) {
            try { if (Directory.Exists(dir)) Directory.Delete(dir, true); } catch { }
        }
        createdLiveDirs.Clear();
    }

    private string ResolveLivePreviewDir()
    {
        string proj = projectFolder != null ? projectFolder() : null;
        string dir = (!String.IsNullOrWhiteSpace(proj) && Directory.Exists(proj))
            ? System.IO.Path.Combine(proj, ".orchestra", "latex-live", liveSessionId)
            : System.IO.Path.Combine(System.IO.Path.GetTempPath(), "orchestra-live-" + liveSessionId);
        if (!createdLiveDirs.Contains(dir)) createdLiveDirs.Add(dir);
        return dir;
    }

    private async Task RunLiveCompileAsync(string snapshot)
    {
        liveCompiling = true;
        liveCompileQueued = false;
        liveCancelled = false;
        UpdateLabels();

        try {
            string cli = orchestraExe != null ? orchestraExe() : null;
            if (String.IsNullOrEmpty(cli) || !File.Exists(cli)) return;

            string liveDir = ResolveLivePreviewDir();
            string inputTex;
            if (DocumentPath != null && !IsDirty && File.Exists(DocumentPath)) {
                inputTex = DocumentPath;
            } else {
                Directory.CreateDirectory(liveDir);
                inputTex = System.IO.Path.Combine(liveDir, "preview.tex");
                File.WriteAllText(inputTex, snapshot, new UTF8Encoding(false));
            }

            string workDir = Directory.Exists(projectFolder()) ? projectFolder() : liveDir;
            string storageDir = System.IO.Path.Combine(workDir, ".orchestra", "sessions");
            string cmdArgs = String.Join(" ", new[] {
                "--storage-dir", storageDir, "latex", "--json", "--timeout", "60", inputTex
            }.Select(OrchestraDesktop.Quote));

            var info = new ProcessStartInfo(cli, cmdArgs) {
                WorkingDirectory = workDir,
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                StandardOutputEncoding = Encoding.UTF8,
                StandardErrorEncoding = Encoding.UTF8
            };

            string stdout;
            string stderr;
            int exitCode;
            using (var job = new ProcessJob())
            using (var process = new Process { StartInfo = info }) {
                liveJob = job;
                liveProcess = process;
                process.Start();
                try { job.Attach(process); } catch { process.Kill(); throw; }
                var outTask = process.StandardOutput.ReadToEndAsync();
                var errTask = process.StandardError.ReadToEndAsync();
                await Task.WhenAll(outTask, errTask, Task.Run((Action)process.WaitForExit));
                stdout = outTask.Result;
                stderr = errTask.Result;
                exitCode = process.ExitCode;
                liveProcess = null;
                liveJob = null;
            }

            if (liveCancelled || disposed) return;

            if (!String.IsNullOrWhiteSpace(stdout)) {
                var report = new JavaScriptSerializer().DeserializeObject(stdout) as Dictionary<string, object>;
                if (report != null) {
                    await ApplyReportAsync(report, snapshot);
                }
            } else if (exitCode != 0) {
                await ApplyReportAsync(new Dictionary<string, object> {
                    { "succeeded", false },
                    { "log", stderr ?? "Error al compilar la vista previa." }
                }, snapshot);
            }
        } catch (Exception error) {
            if (!liveCancelled && !disposed) ShowError(error);
        } finally {
            liveCompiling = false;
            liveProcess = null;
            liveJob = null;
            UpdateLabels();
            if (!disposed && !liveCancelled && (liveCompileQueued || (AutoCompileEnabled && SourceText != snapshot))) {
                liveCompileQueued = false;
                ScheduleAutoCompile();
            }
        }
    }

    // ================= DOCUMENT FILE OPERATIONS =================

    internal void SetBusy(bool isBusy)
    {
        busy = isBusy;
        cancelButton.IsEnabled = isBusy;
        cancelButton.Visibility = isBusy ? Visibility.Visible : Visibility.Collapsed;
        UpdateLabels();
    }

    private void UpdateLabels()
    {
        if (fileLabel == null) return;
        fileLabel.Text = (DocumentPath == null ? "Sin guardar" : System.IO.Path.GetFileName(DocumentPath)) + (IsDirty ? " *" : "");
        fileLabel.ToolTip = DocumentPath;
        foreach (var button in documentActions) button.IsEnabled = !busy;
        source.IsReadOnly = busy;
        visualEditor.IsReadOnly = busy;

        if (previewLabel != null) {
            if (busy || liveCompiling) {
                statusDot.Fill = Brush("#2563EB");
                previewLabel.Text = pageCount == 0 ? "Compilando vista previa PDF…" : ("Actualizando PDF… · Pág. " + (pageIndex + 1) + "/" + pageCount);
            } else if (pageCount == 0) {
                statusDot.Fill = Brush("#A1A1AA");
                previewLabel.Text = "Vista previa automática lista";
            } else if (SourceText != compiledText) {
                statusDot.Fill = Brush("#D97706");
                previewLabel.Text = "Página " + (pageIndex + 1) + " / " + pageCount + (AutoCompileEnabled ? " · Actualizando al pausar" : " · Cambios sin compilar");
            } else {
                statusDot.Fill = Brush("#16A34A");
                previewLabel.Text = "Página " + (pageIndex + 1) + " / " + pageCount + " · Al día";
            }
        }

        if (paperFrame != null) paperFrame.Visibility = HasPreview ? Visibility.Visible : Visibility.Collapsed;
        if (emptyPreviewHint != null) emptyPreviewHint.Visibility = HasPreview ? Visibility.Collapsed : Visibility.Visible;
        if (previousPage != null) previousPage.IsEnabled = !rendering && pageCount > 0 && pageIndex > 0;
        if (nextPage != null) nextPage.IsEnabled = !rendering && pageIndex + 1 < pageCount;
        if (openPdf != null) openPdf.IsEnabled = pdfPath != null && File.Exists(pdfPath);
        if (zoomFitBtn != null) zoomFitBtn.Content = zoomPercent == 0 ? "Ajustar" : (zoomPercent + "%");
    }

    internal void NewDocument()
    {
        CancelLiveCompile();
        DocumentPath = null;
        savedText = Template;
        SourceText = Template;
        ResetPreview();
        UpdateLabels();
        ScheduleAutoCompile();
    }

    private static string ReadSource(string path)
    {
        using (var reader = new StreamReader(path, new UTF8Encoding(false, true), true)) return reader.ReadToEnd();
    }

    internal void OpenFile(string path)
    {
        CancelLiveCompile();
        string text = ReadSource(path);
        DocumentPath = System.IO.Path.GetFullPath(path);
        savedText = text;
        SourceText = text;
        ResetPreview();
        UpdateLabels();
        ScheduleAutoCompile();
    }

    internal void SaveFile(string path, bool overwriteConfirmed = false)
    {
        path = System.IO.Path.GetFullPath(path);
        if (!String.Equals(System.IO.Path.GetExtension(path), ".tex", StringComparison.OrdinalIgnoreCase))
            throw new IOException("Guarda el documento con extensión .tex.");
        if (File.Exists(path)) {
            if (String.Equals(path, DocumentPath, StringComparison.OrdinalIgnoreCase)) {
                if (ReadSource(path) != savedText)
                    throw new IOException("El archivo ha cambiado fuera del editor. Usa Guardar como para conservar ambas versiones.");
            } else if (!overwriteConfirmed) {
                throw new IOException("El archivo ya existe. Usa Guardar como para confirmar que deseas reemplazarlo.");
            }
        }
        string temporary = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try {
            File.WriteAllText(temporary, SourceText, new UTF8Encoding(false));
            if (File.Exists(path)) File.Replace(temporary, path, null);
            else File.Move(temporary, path);
        } finally { if (File.Exists(temporary)) File.Delete(temporary); }
        DocumentPath = path;
        savedText = SourceText;
        UpdateLabels();
    }

    internal bool SaveDocument(bool saveAs)
    {
        try {
            string path = DocumentPath;
            if (path == null || saveAs) {
                var dialog = new SaveFileDialog {
                    Filter = "LaTeX (*.tex)|*.tex", DefaultExt = ".tex", AddExtension = true,
                    FileName = path == null ? "documento.tex" : System.IO.Path.GetFileName(path),
                    InitialDirectory = path == null ? projectFolder() : System.IO.Path.GetDirectoryName(path),
                    OverwritePrompt = true
                };
                if (dialog.ShowDialog(Window.GetWindow(this)) != true) return false;
                path = dialog.FileName;
            }
            SaveFile(path, saveAs || DocumentPath == null);
            return true;
        } catch (Exception error) { ShowError(error); return false; }
    }

    private void OpenDialog()
    {
        if (!ConfirmClose()) return;
        var dialog = new OpenFileDialog {
            Filter = "LaTeX (*.tex)|*.tex", CheckFileExists = true, InitialDirectory = projectFolder()
        };
        if (dialog.ShowDialog(Window.GetWindow(this)) == true) OpenFile(dialog.FileName);
    }

    internal bool ConfirmClose()
    {
        if (!IsDirty) return true;
        var choice = MessageBox.Show(Window.GetWindow(this), "¿Guardar los cambios del documento LaTeX?",
            "Orchestra · Documento sin guardar", MessageBoxButton.YesNoCancel, MessageBoxImage.Question);
        return choice == MessageBoxResult.No || (choice == MessageBoxResult.Yes && SaveDocument(false));
    }

    private void ResetPreview()
    {
        pageCount = 0;
        pageIndex = 0;
        pdfPath = null;
        compiledText = null;
        preview.Source = null;
        diagnostics.ItemsSource = null;
        log.Clear();
        UpdateDiagnosticsBadge(0, false);
        if (!diagnosticsPinnedByUser) SetDiagnosticsVisible(false);
    }

    // ================= COMPILATION REPORT & PDF RENDERING =================

    internal async Task ApplyReportAsync(Dictionary<string, object> report, string builtText)
    {
        log.Text = Value(report, "log");
        var rows = report.ContainsKey("diagnostics") ? report["diagnostics"] as object[] : null;
        var parsedDiagnostics = (rows ?? new object[0]).Cast<Dictionary<string, object>>().Select(row => {
            int line; Int32.TryParse(Value(row, "line"), out line);
            return new EditorDiagnostic {
                Line = line, File = Value(row, "file"),
                Message = Value(row, "message"), Severity = Value(row, "severity")
            };
        }).ToArray();
        diagnostics.ItemsSource = parsedDiagnostics;

        int errorCount = parsedDiagnostics.Count(d => !String.Equals(d.Severity, "warning", StringComparison.OrdinalIgnoreCase));
        bool succeeded = Value(report, "succeeded") == "True";
        UpdateDiagnosticsBadge(errorCount, !succeeded);

        if (!succeeded) {
            SetDiagnosticsVisible(true);
            bottomTabs.SelectedIndex = parsedDiagnostics.Length > 0 ? 0 : 1;
            statusDot.Fill = Brush("#DC2626");
            previewLabel.Text = pageCount > 0
                ? "Último PDF correcto · La compilación actual ha fallado"
                : "La compilación ha fallado · Revisa los errores abajo";
            return;
        }

        if (!diagnosticsPinnedByUser) SetDiagnosticsVisible(false);
        uint targetPage = pageIndex;
        string cleanPdf = StripExtendedPrefix(Value(report, "pdf_path"));
        await RenderPageAsync(targetPage, cleanPdf);
        compiledText = builtText;
        UpdateLabels();
    }

    private static string StripExtendedPrefix(string path)
    {
        if (String.IsNullOrEmpty(path)) return path;
        if (path.StartsWith(@"\\?\UNC\", StringComparison.OrdinalIgnoreCase)) return @"\\" + path.Substring(8);
        if (path.StartsWith(@"\\?\", StringComparison.Ordinal)) return path.Substring(4);
        return path;
    }

    private void UpdateDiagnosticsBadge(int errorCount, bool failed)
    {
        if (failed || errorCount > 0) {
            errorsToggleBtn.Content = errorCount > 0 ? ("Errores (" + errorCount + ")") : "Error";
            errorsToggleBtn.Foreground = Brush("#DC2626");
        } else {
            errorsToggleBtn.Content = "Registro";
            errorsToggleBtn.Foreground = Brush("#3F3F46");
        }
    }

    private void SetDiagnosticsVisible(bool visible)
    {
        diagnosticsOpen = visible;
        diagnosticsRow.Height = visible ? new GridLength(150) : new GridLength(0);
    }

    private void AdjustZoom(int delta)
    {
        int next = (zoomPercent == 0 ? 100 : zoomPercent) + delta;
        if (next < 50) next = 50;
        if (next > 225) next = 225;
        SetZoom(next);
    }

    private void SetZoom(int percent)
    {
        zoomPercent = percent;
        ApplyZoomLayout();
        UpdateLabels();
    }

    private void ApplyZoomLayout()
    {
        var bmp = preview.Source as BitmapSource;
        if (zoomPercent == 0 || bmp == null) {
            preview.Width = Double.NaN;
            preview.Stretch = Stretch.Uniform;
            pdfScroll.HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled;
        } else {
            // PdfRenderer renders at 1600px wide (~2x logical width); 100% = crisp 760px page.
            preview.Stretch = Stretch.UniformToFill;
            preview.Width = Math.Round(760.0 * zoomPercent / 100.0);
            pdfScroll.HorizontalScrollBarVisibility = ScrollBarVisibility.Auto;
        }
    }

    private async void RenderPage(uint page)
    {
        try { await RenderPageAsync(page); } catch (Exception error) { ShowError(error); }
    }

    private async Task RenderPageAsync(uint page, string path = null)
    {
        if (rendering) return;
        rendering = true;
        UpdateLabels();
        string imagePath = System.IO.Path.Combine(System.IO.Path.GetTempPath(), "orchestra-pdf-" + Guid.NewGuid().ToString("N") + ".png");
        try {
            path = path ?? pdfPath;
            string helper = System.IO.Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "Orchestra-PdfRenderer.exe");
            if (!File.Exists(helper)) throw new FileNotFoundException("Falta Orchestra-PdfRenderer.exe junto al IDE.");
            if (pageCount > 0 && page >= pageCount) page = pageCount - 1;

            // If a new document has fewer pages than current pageIndex, retry page 0 on out-of-range.
            var result = await InvokePdfRendererAsync(helper, path, page, imagePath);
            if ((result == null || Value(result, "succeeded") != "True") && page > 0) {
                page = 0;
                result = await InvokePdfRendererAsync(helper, path, 0, imagePath);
            }
            if (result == null || Value(result, "succeeded") != "True")
                throw new IOException(result == null ? "No se pudo renderizar el PDF." : Value(result, "error"));
            uint count;
            if (!UInt32.TryParse(Value(result, "page_count"), out count) || count == 0)
                throw new IOException("El PDF no tiene páginas.");
            using (var input = File.OpenRead(imagePath)) {
                var bitmap = new BitmapImage();
                bitmap.BeginInit();
                bitmap.CacheOption = BitmapCacheOption.OnLoad;
                bitmap.StreamSource = input;
                bitmap.EndInit();
                bitmap.Freeze();
                preview.Source = bitmap;
            }
            pageCount = count;
            pdfPath = path;
            pageIndex = page;
            ApplyZoomLayout();
        } finally {
            if (File.Exists(imagePath)) File.Delete(imagePath);
            rendering = false;
            UpdateLabels();
        }
    }

    private static async Task<Dictionary<string, object>> InvokePdfRendererAsync(string helper, string path, uint page, string imagePath)
    {
        using (var job = new ProcessJob())
        using (var process = new Process {
            StartInfo = new ProcessStartInfo(helper, OrchestraDesktop.Quote(path) + " " + page + " " + OrchestraDesktop.Quote(imagePath)) {
                UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardOutput = true, StandardOutputEncoding = Encoding.UTF8
            }
        }) {
            process.Start();
            try { job.Attach(process); } catch { process.Kill(); throw; }
            var line = process.StandardOutput.ReadLineAsync();
            if (await Task.WhenAny(line, Task.Delay(15000)) != line)
                throw new IOException("Se agotó el tiempo de vista previa PDF.");
            var result = new JavaScriptSerializer().DeserializeObject(await line ?? "{}") as Dictionary<string, object>;
            job.Terminate();
            if (!await Task.Run(() => process.WaitForExit(2000)))
                throw new IOException("No se pudo cerrar el renderizador PDF.");
            return result;
        }
    }

    // ================= UI HELPERS =================

    private void ShowError(Exception error)
    {
        log.Text = error.Message;
        diagnostics.ItemsSource = new[] { new EditorDiagnostic { Message = error.Message, Severity = "error" } };
        UpdateDiagnosticsBadge(1, true);
        SetDiagnosticsVisible(true);
    }

    private static SolidColorBrush Brush(string color)
    {
        return (SolidColorBrush)new BrushConverter().ConvertFromString(color);
    }

    private Button Button(string text, Action action)
    {
        var button = new Button {
            Content = text, Padding = new Thickness(9, 5, 9, 5),
            Margin = new Thickness(0, 0, 5, 0), FontSize = 11.5
        };
        button.SetResourceReference(FrameworkElement.StyleProperty, "ModernButton");
        button.Click += delegate { try { action(); } catch (Exception error) { ShowError(error); } };
        return button;
    }

    private Button SmallButton(string text, string tooltip, Action action)
    {
        var button = new Button {
            Content = text, ToolTip = tooltip,
            Padding = new Thickness(7, 3, 7, 3),
            Margin = new Thickness(0, 0, 4, 0),
            FontSize = 11
        };
        button.SetResourceReference(FrameworkElement.StyleProperty, "ModernButton");
        button.Click += delegate { try { action(); } catch (Exception error) { ShowError(error); } };
        return button;
    }

    private Button FormatButton(string text, string tooltip, Action action)
    {
        var button = new Button {
            Content = text, ToolTip = tooltip,
            Padding = new Thickness(6, 3, 6, 3),
            Margin = new Thickness(0, 0, 2, 0),
            FontSize = 11
        };
        button.SetResourceReference(FrameworkElement.StyleProperty, "GhostButton");
        button.Click += delegate { try { action(); } catch (Exception error) { ShowError(error); } };
        return button;
    }

    private static Border FormatSeparator()
    {
        return new Border {
            Width = 1, Height = 16, Background = Brush("#E4E4E7"),
            Margin = new Thickness(4, 0, 6, 0), VerticalAlignment = VerticalAlignment.Center
        };
    }

    private static Button CreateSegmentButton(string text, bool active, Action action)
    {
        var btn = new Button {
            Content = text,
            Padding = new Thickness(11, 4, 11, 4),
            FontSize = 11.5,
            Cursor = Cursors.Hand,
            BorderThickness = new Thickness(0)
        };
        StyleSegmentButton(btn, active);
        btn.Click += delegate { action(); };
        return btn;
    }

    private static void StyleSegmentButton(Button btn, bool active)
    {
        btn.Background = active ? Brushes.White : Brushes.Transparent;
        btn.Foreground = active ? Brush("#09090B") : Brush("#52525B");
        btn.FontWeight = active ? FontWeights.SemiBold : FontWeights.Normal;
    }

    private static TextBox CreateBorderlessInput(string placeholder, double fontSize, FontWeight weight, Brush foreground)
    {
        return new TextBox {
            FontFamily = new FontFamily("Segoe UI"),
            FontSize = fontSize,
            FontWeight = weight,
            Foreground = foreground,
            Background = Brushes.Transparent,
            BorderThickness = new Thickness(0),
            Padding = new Thickness(0, 2, 0, 2),
            ToolTip = placeholder
        };
    }

    private Button DocumentButton(string text, Action action)
    {
        var button = Button(text, action);
        documentActions.Add(button);
        return button;
    }

    private static string Value(Dictionary<string, object> item, string key)
    {
        object value;
        return item.TryGetValue(key, out value) && value != null ? value.ToString() : "";
    }

    private sealed class EditorDiagnostic
    {
        public int Line;
        public string File;
        public string Message;
        public string Severity;
        public override string ToString()
        {
            return (Line > 0 ? "L" + Line + ": " : "") + (Severity == "warning" ? "Aviso: " : "") + Message;
        }
    }
}
