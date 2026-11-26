using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Documents;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;

internal static class OrchestraDesktop
{
    [STAThread]
    private static void Main()
    {
        var app = new Application();
        app.ShutdownMode = ShutdownMode.OnMainWindowClose;
        string baseDir = AppDomain.CurrentDomain.BaseDirectory;
        string cliPath = System.IO.Path.Combine(baseDir, "orchestra.exe");
        string initialFolder = ResolveDefaultWorkspace(Environment.CurrentDirectory, baseDir);
        var window = new OrchestraWindow(cliPath, initialFolder, true);
        app.Run(window);
    }

    internal static string ResolveDefaultWorkspace(string currentDir, string baseDir)
    {
        try {
            string fullCurrent = System.IO.Path.GetFullPath(currentDir).TrimEnd('\\', '/');
            string fullBase = System.IO.Path.GetFullPath(baseDir).TrimEnd('\\', '/');
            var dir = new DirectoryInfo(fullBase);
            if (dir.Parent != null && dir.Parent.Parent != null
                && String.Equals(dir.Parent.Name, "dist", StringComparison.OrdinalIgnoreCase)) {
                return dir.Parent.Parent.FullName;
            }
            return fullCurrent;
        } catch {
            return Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        }
    }

    // Windows executable arguments use backslash escaping only before quotes and the closing quote.
    internal static string Quote(string value)
    {
        var result = new StringBuilder("\"");
        int slashes = 0;
        foreach (char character in value) {
            if (character == '\\') { slashes++; continue; }
            if (character == '"') result.Append('\\', slashes * 2 + 1);
            else result.Append('\\', slashes);
            result.Append(character);
            slashes = 0;
        }
        result.Append('\\', slashes * 2);
        return result.Append('"').ToString();
    }
}

internal enum WorkspaceMode
{
    Run,
    Agora,
    Plan,
    Parallel,
    Sessions,
    Memory,
    Validate
}

internal sealed class OrchestraWindow : Window
{
    // Clean architectural Light Mode palette (neutral paper/zinc, zero AI gradients).
    // Color is reserved strictly for semantic state and subtle provider dots.
    private static readonly SolidColorBrush BgWindow = Brush("#FFFFFF");
    private static readonly SolidColorBrush BgSidebar = Brush("#F6F6F7");
    private static readonly SolidColorBrush BgSurface = Brush("#F4F4F5");
    private static readonly SolidColorBrush BgSurfaceElevated = Brush("#EBEBEF");
    private static readonly SolidColorBrush BgConsole = Brush("#FAFAFA");
    private static readonly SolidColorBrush BorderSubtle = Brush("#E4E4E7");
    private static readonly SolidColorBrush BorderAccent = Brush("#D4D4D8");
    private static readonly SolidColorBrush TextPrimary = Brush("#09090B");
    private static readonly SolidColorBrush TextSecondary = Brush("#52525B");
    private static readonly SolidColorBrush TextMuted = Brush("#71717A");
    private static readonly SolidColorBrush AccentIndigo = Brush("#09090B");
    private static readonly SolidColorBrush AccentViolet = Brush("#3F3F46");
    private static readonly SolidColorBrush AccentEmerald = Brush("#16A34A");
    private static readonly SolidColorBrush AccentAmber = Brush("#D97706");
    private static readonly SolidColorBrush AccentSky = Brush("#2563EB");
    private static readonly SolidColorBrush AccentFuchsia = Brush("#C026D3");
    private static readonly SolidColorBrush AccentRose = Brush("#DC2626");

    private const string ThemeXaml = @"
<ResourceDictionary xmlns=""http://schemas.microsoft.com/winfx/2006/xaml/presentation""
                    xmlns:x=""http://schemas.microsoft.com/winfx/2006/xaml"">
    <SolidColorBrush x:Key=""BgSurface"" Color=""#FFFFFF""/>
    <SolidColorBrush x:Key=""BgHover"" Color=""#F4F4F5""/>
    <SolidColorBrush x:Key=""BgPressed"" Color=""#E4E4E7""/>
    <SolidColorBrush x:Key=""BorderSubtle"" Color=""#E4E4E7""/>
    <SolidColorBrush x:Key=""TextPrimary"" Color=""#09090B""/>
    <SolidColorBrush x:Key=""TextSecondary"" Color=""#52525B""/>

    <Style x:Key=""ModernButton"" TargetType=""Button"">
        <Setter Property=""Background"" Value=""#FFFFFF""/>
        <Setter Property=""Foreground"" Value=""#18181B""/>
        <Setter Property=""BorderBrush"" Value=""#D4D4D8""/>
        <Setter Property=""BorderThickness"" Value=""1""/>
        <Setter Property=""Padding"" Value=""11,5""/>
        <Setter Property=""FontFamily"" Value=""Segoe UI""/>
        <Setter Property=""FontSize"" Value=""12""/>
        <Setter Property=""FontWeight"" Value=""Medium""/>
        <Setter Property=""Cursor"" Value=""Hand""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            BorderBrush=""{TemplateBinding BorderBrush}""
                            BorderThickness=""{TemplateBinding BorderThickness}""
                            CornerRadius=""5"" Padding=""{TemplateBinding Padding}"">
                        <ContentPresenter HorizontalAlignment=""Center"" VerticalAlignment=""Center""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsMouseOver"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#F4F4F5""/>
                            <Setter TargetName=""bd"" Property=""BorderBrush"" Value=""#A1A1AA""/>
                            <Setter Property=""Foreground"" Value=""#09090B""/>
                        </Trigger>
                        <Trigger Property=""IsPressed"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#E4E4E7""/>
                        </Trigger>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.42""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""GhostButton"" TargetType=""Button"" BasedOn=""{StaticResource ModernButton}"">
        <Setter Property=""Background"" Value=""Transparent""/>
        <Setter Property=""Foreground"" Value=""#52525B""/>
        <Setter Property=""BorderBrush"" Value=""Transparent""/>
        <Setter Property=""Padding"" Value=""8,3""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            BorderBrush=""{TemplateBinding BorderBrush}""
                            BorderThickness=""1"" CornerRadius=""5"" Padding=""{TemplateBinding Padding}"">
                        <ContentPresenter HorizontalAlignment=""Center"" VerticalAlignment=""Center""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsMouseOver"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#EAEAEF""/>
                            <Setter Property=""Foreground"" Value=""#09090B""/>
                        </Trigger>
                        <Trigger Property=""IsPressed"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#E0E0E6""/>
                        </Trigger>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.42""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""PrimaryButton"" TargetType=""Button"" BasedOn=""{StaticResource ModernButton}"">
        <Setter Property=""Background"" Value=""#09090B""/>
        <Setter Property=""Foreground"" Value=""#FAFAFA""/>
        <Setter Property=""BorderBrush"" Value=""#09090B""/>
        <Setter Property=""FontWeight"" Value=""SemiBold""/>
        <Setter Property=""Padding"" Value=""16,7""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            BorderBrush=""{TemplateBinding BorderBrush}""
                            BorderThickness=""1"" CornerRadius=""6"" Padding=""{TemplateBinding Padding}"">
                        <ContentPresenter HorizontalAlignment=""Center"" VerticalAlignment=""Center""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsMouseOver"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#27272A""/>
                            <Setter TargetName=""bd"" Property=""BorderBrush"" Value=""#27272A""/>
                        </Trigger>
                        <Trigger Property=""IsPressed"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#000000""/>
                        </Trigger>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.38""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""AgoraButton"" TargetType=""Button"" BasedOn=""{StaticResource PrimaryButton}""/>

    <Style x:Key=""DangerButton"" TargetType=""Button"" BasedOn=""{StaticResource PrimaryButton}"">
        <Setter Property=""Background"" Value=""#DC2626""/>
        <Setter Property=""Foreground"" Value=""#FFFFFF""/>
        <Setter Property=""BorderBrush"" Value=""#DC2626""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            BorderBrush=""{TemplateBinding BorderBrush}""
                            BorderThickness=""1"" CornerRadius=""6"" Padding=""{TemplateBinding Padding}"">
                        <ContentPresenter HorizontalAlignment=""Center"" VerticalAlignment=""Center""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsMouseOver"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#B91C1C""/>
                        </Trigger>
                        <Trigger Property=""IsPressed"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#991B1B""/>
                        </Trigger>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.38""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""NavButton"" TargetType=""Button"">
        <Setter Property=""Background"" Value=""Transparent""/>
        <Setter Property=""Foreground"" Value=""#52525B""/>
        <Setter Property=""BorderThickness"" Value=""0""/>
        <Setter Property=""Padding"" Value=""10,7""/>
        <Setter Property=""HorizontalContentAlignment"" Value=""Left""/>
        <Setter Property=""FontFamily"" Value=""Segoe UI""/>
        <Setter Property=""FontSize"" Value=""12.5""/>
        <Setter Property=""FontWeight"" Value=""Normal""/>
        <Setter Property=""Cursor"" Value=""Hand""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            CornerRadius=""5"" Padding=""{TemplateBinding Padding}"" Margin=""0,1"">
                        <ContentPresenter HorizontalAlignment=""{TemplateBinding HorizontalContentAlignment}"" VerticalAlignment=""Center""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsMouseOver"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#ECECF0""/>
                            <Setter Property=""Foreground"" Value=""#09090B""/>
                        </Trigger>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.45""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""NavButtonActive"" TargetType=""Button"" BasedOn=""{StaticResource NavButton}"">
        <Setter Property=""Background"" Value=""#E9E9EE""/>
        <Setter Property=""Foreground"" Value=""#09090B""/>
        <Setter Property=""FontWeight"" Value=""SemiBold""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            CornerRadius=""5"" Padding=""{TemplateBinding Padding}"" Margin=""0,1"">
                        <Grid>
                            <Border Width=""2"" Height=""14"" Background=""#09090B"" CornerRadius=""1""
                                    HorizontalAlignment=""Left"" Margin=""-10,0,0,0""/>
                            <ContentPresenter HorizontalAlignment=""{TemplateBinding HorizontalContentAlignment}"" VerticalAlignment=""Center""/>
                        </Grid>
                    </Border>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""DarkTextBox"" TargetType=""TextBox"">
        <Setter Property=""Background"" Value=""#FFFFFF""/>
        <Setter Property=""Foreground"" Value=""#09090B""/>
        <Setter Property=""CaretBrush"" Value=""#09090B""/>
        <Setter Property=""SelectionBrush"" Value=""#D4D4D8""/>
        <Setter Property=""BorderBrush"" Value=""#D4D4D8""/>
        <Setter Property=""BorderThickness"" Value=""1""/>
        <Setter Property=""Padding"" Value=""8,5""/>
        <Setter Property=""FontFamily"" Value=""Segoe UI""/>
        <Setter Property=""FontSize"" Value=""12""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""TextBox"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            BorderBrush=""{TemplateBinding BorderBrush}""
                            BorderThickness=""{TemplateBinding BorderThickness}""
                            CornerRadius=""5"">
                        <ScrollViewer x:Name=""PART_ContentHost"" Margin=""1""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsKeyboardFocused"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""BorderBrush"" Value=""#18181B""/>
                        </Trigger>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.5""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""DarkComboBox"" TargetType=""ComboBox"">
        <Setter Property=""Foreground"" Value=""#18181B""/>
        <Setter Property=""Background"" Value=""#FFFFFF""/>
        <Setter Property=""BorderBrush"" Value=""#D4D4D8""/>
        <Setter Property=""BorderThickness"" Value=""1""/>
        <Setter Property=""FontFamily"" Value=""Segoe UI""/>
        <Setter Property=""FontSize"" Value=""12""/>
        <Setter Property=""Padding"" Value=""9,4""/>
        <Setter Property=""Cursor"" Value=""Hand""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""ComboBox"">
                    <Grid>
                        <ToggleButton x:Name=""Toggle"" Focusable=""False"" ClickMode=""Press""
                                      IsChecked=""{Binding Path=IsDropDownOpen, Mode=TwoWay, RelativeSource={RelativeSource TemplatedParent}}"">
                            <ToggleButton.Template>
                                <ControlTemplate TargetType=""ToggleButton"">
                                    <Border x:Name=""bd"" Background=""#FFFFFF"" BorderBrush=""#D4D4D8""
                                            BorderThickness=""1"" CornerRadius=""5"" Padding=""9,4"">
                                        <Grid>
                                            <Grid.ColumnDefinitions>
                                                <ColumnDefinition Width=""*""/>
                                                <ColumnDefinition Width=""16""/>
                                            </Grid.ColumnDefinitions>
                                            <Path Grid.Column=""1"" HorizontalAlignment=""Right"" VerticalAlignment=""Center""
                                                  Fill=""#71717A"" Data=""M 0 0 L 3.5 3.5 L 7 0 Z""/>
                                        </Grid>
                                    </Border>
                                    <ControlTemplate.Triggers>
                                        <Trigger Property=""IsMouseOver"" Value=""True"">
                                            <Setter TargetName=""bd"" Property=""BorderBrush"" Value=""#A1A1AA""/>
                                            <Setter TargetName=""bd"" Property=""Background"" Value=""#FAFAFA""/>
                                        </Trigger>
                                    </ControlTemplate.Triggers>
                                </ControlTemplate>
                            </ToggleButton.Template>
                        </ToggleButton>
                        <ContentPresenter IsHitTestVisible=""False""
                                          Content=""{TemplateBinding SelectionBoxItem}""
                                          ContentTemplate=""{TemplateBinding SelectionBoxItemTemplate}""
                                          Margin=""9,4,22,4"" VerticalAlignment=""Center"" HorizontalAlignment=""Left""/>
                        <Popup x:Name=""Popup"" Placement=""Bottom"" IsOpen=""{TemplateBinding IsDropDownOpen}""
                               AllowsTransparency=""True"" Focusable=""False"" PopupAnimation=""Fade"">
                            <Border Background=""#FFFFFF"" BorderBrush=""#D4D4D8"" BorderThickness=""1""
                                    CornerRadius=""6"" Margin=""0,3,0,0"" Padding=""3""
                                    MinWidth=""{TemplateBinding ActualWidth}"">
                                <ScrollViewer SnapsToDevicePixels=""True"">
                                    <StackPanel IsItemsHost=""True""/>
                                </ScrollViewer>
                            </Border>
                        </Popup>
                    </Grid>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.42""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
        <Setter Property=""ItemContainerStyle"">
            <Setter.Value>
                <Style TargetType=""ComboBoxItem"">
                    <Setter Property=""Foreground"" Value=""#18181B""/>
                    <Setter Property=""Padding"" Value=""8,5""/>
                    <Setter Property=""Cursor"" Value=""Hand""/>
                    <Setter Property=""Template"">
                        <Setter.Value>
                            <ControlTemplate TargetType=""ComboBoxItem"">
                                <Border x:Name=""bd"" Background=""Transparent"" CornerRadius=""4"" Padding=""{TemplateBinding Padding}"">
                                    <ContentPresenter/>
                                </Border>
                                <ControlTemplate.Triggers>
                                    <Trigger Property=""IsHighlighted"" Value=""True"">
                                        <Setter TargetName=""bd"" Property=""Background"" Value=""#F4F4F5""/>
                                    </Trigger>
                                    <Trigger Property=""IsSelected"" Value=""True"">
                                        <Setter TargetName=""bd"" Property=""Background"" Value=""#EAEAEF""/>
                                        <Setter Property=""Foreground"" Value=""#09090B""/>
                                        <Setter Property=""FontWeight"" Value=""SemiBold""/>
                                    </Trigger>
                                </ControlTemplate.Triggers>
                            </ControlTemplate>
                        </Setter.Value>
                    </Setter>
                </Style>
            </Setter.Value>
        </Setter>
    </Style>

    <Style TargetType=""ScrollBar"">
        <Setter Property=""Width"" Value=""7""/>
        <Setter Property=""MinWidth"" Value=""7""/>
        <Setter Property=""Background"" Value=""Transparent""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""ScrollBar"">
                    <Track x:Name=""PART_Track"" IsDirectionReversed=""True"">
                        <Track.Thumb>
                            <Thumb>
                                <Thumb.Template>
                                    <ControlTemplate TargetType=""Thumb"">
                                        <Border x:Name=""thumb"" Background=""#D4D4D8"" CornerRadius=""3"" Margin=""1""/>
                                        <ControlTemplate.Triggers>
                                            <Trigger Property=""IsMouseOver"" Value=""True"">
                                                <Setter TargetName=""thumb"" Property=""Background"" Value=""#A1A1AA""/>
                                            </Trigger>
                                        </ControlTemplate.Triggers>
                                    </ControlTemplate>
                                </Thumb.Template>
                            </Thumb>
                        </Track.Thumb>
                    </Track>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>
</ResourceDictionary>";

    private readonly string executable;
    private readonly Func<string, ProcessStartInfo> installerStartInfo;
    private readonly Func<string, ProcessStartInfo> loginStartInfo;
    private readonly JavaScriptSerializer json = new JavaScriptSerializer { MaxJsonLength = 16 * 1024 * 1024 };
    private readonly List<UIElement> editingControls = new List<UIElement>();
    private readonly Dictionary<WorkspaceMode, Button> navButtons = new Dictionary<WorkspaceMode, Button>();
    private readonly Dictionary<string, ProviderBadge> providerBadges = new Dictionary<string, ProviderBadge>();

    private WorkspaceMode currentMode = WorkspaceMode.Run;
    private bool showingLogs;
    private bool autoDetectOnLoad;

    // UI Elements
    private TextBox folderBox;
    private TextBox promptBox;
    private ComboBox agentCombo;
    private ComboBox policyCombo;
    private ComboBox roundsCombo;
    private TextBlock agentLabel;
    private StackPanel agentPanelHost;
    private StackPanel perAgentPanel;
    private ComboBox perAgentCombo;
    private PlanMapView planMap;
    private bool mapActive;
    private StackPanel roundsPanel;
    private StackPanel policyPanel;
    private TextBlock headerTitle;
    private TextBlock headerSubtitle;
    private Button primaryCta;
    private Button runPlanHeaderBtn;
    private Button newSessionBtn;
    private Button stopBtn;
    private Button viewTabBtn;
    private Button logTabBtn;
    private Button copyBtn;
    private Button detectBtn;
    private ScrollViewer canvasScroll;
    private StackPanel canvasStack;
    private TextBox streamTextBox;
    private TextBox logTextBox;
    private Border composerCard;
    private Ellipse statusDot;
    private TextBlock statusText;
    private TextBlock footerPathText;

    // Runtime state
    private Process running;
    private ProcessJob processJob;
    private bool cancelled;
    private bool closing;
    private bool hasDelta;
    private string pendingPlan;
    private string planFolder;
    private string activeSessionId;
    private string pendingSessionId;
    private string activeSessionAgent;
    private string currentRunPrompt;
    private readonly List<SessionTurnView> activeTurns = new List<SessionTurnView>();
    private readonly List<Dictionary<string, object>> loadedSessions = new List<Dictionary<string, object>>();
    private readonly StringBuilder rawStdout = new StringBuilder();
    private readonly StringBuilder plainOutput = new StringBuilder();

    internal Task CurrentOperation = Task.FromResult(0);
    internal string OutputText { get { return plainOutput.ToString(); } }
    internal string LogText { get { return logTextBox != null ? logTextBox.Text : ""; } }
    internal string StatusText { get { return statusText != null ? statusText.Text : ""; } }
    internal string ActiveSessionId { get { return activeSessionId; } }
    internal string FolderPath { get { return folderBox.Text; } set { folderBox.Text = value; } }
    internal string PromptText { get { return promptBox.Text; } set { promptBox.Text = value; } }
    internal int AgentIndex { get { return agentCombo.SelectedIndex; } set { agentCombo.SelectedIndex = value; } }
    internal int PolicyIndex { get { return policyCombo.SelectedIndex; } set { policyCombo.SelectedIndex = value; } }
    internal int RoundsIndex { get { return roundsCombo.SelectedIndex; } set { roundsCombo.SelectedIndex = value; } }
    internal int PerAgentIndex { get { return perAgentCombo.SelectedIndex; } set { perAgentCombo.SelectedIndex = value; } }
    internal PlanMapView PlanMap { get { return planMap; } }
    internal bool PrimaryActionEnabled { get { return primaryCta.IsEnabled; } }
    internal bool StopActionEnabled { get { return stopBtn.IsEnabled; } }

    internal OrchestraWindow(
        string cliExecutable,
        string initialFolder,
        bool autoDetect,
        Func<string, ProcessStartInfo> installerFactory = null,
        Func<string, ProcessStartInfo> loginFactory = null)
    {
        executable = cliExecutable;
        installerStartInfo = installerFactory ?? OfficialInstallerStartInfo;
        loginStartInfo = loginFactory ?? OfficialLoginStartInfo;
        autoDetectOnLoad = autoDetect;

        Title = "Orchestra";
        Width = 1220;
        Height = 820;
        MinWidth = 980;
        MinHeight = 680;
        WindowStartupLocation = WindowStartupLocation.CenterScreen;
        Background = BgWindow;
        Foreground = TextPrimary;
        FontFamily = new FontFamily("Segoe UI");
        UseLayoutRounding = true;
        SnapsToDevicePixels = true;
        TextOptions.SetTextFormattingMode(this, TextFormattingMode.Display);

        var resources = (ResourceDictionary)XamlReader.Parse(ThemeXaml);
        Resources.MergedDictionaries.Add(resources);
        Icon = CreateBrandIcon();

        BuildLayout(initialFolder);
        SwitchMode(WorkspaceMode.Run);
        ShowWelcomeCard();

        SourceInitialized += delegate { ApplyDarkTitleBar(); };
        Loaded += delegate {
            if (autoDetectOnLoad && File.Exists(executable)) {
                CurrentOperation = ExecuteAsync("detect", new List<string> { "detect", "--json" }, false);
            }
        };
        Closing += async delegate(object sender, CancelEventArgs e) {
            if (!CurrentOperation.IsCompleted) {
                e.Cancel = true;
                if (closing) return;
                closing = true;
                await StopAsync();
                await CurrentOperation;
                Close();
                return;
            }
        };
    }

    private void BuildLayout(string initialFolder)
    {
        var rootGrid = new Grid();
        rootGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(248) });
        rootGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        // ================= LEFT SIDEBAR =================
        var sidebarBorder = new Border {
            Background = BgSidebar,
            BorderBrush = BorderSubtle,
            BorderThickness = new Thickness(0, 0, 1, 0),
            Padding = new Thickness(14, 16, 14, 12)
        };
        var sidebarGrid = new Grid();
        sidebarGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto }); // Brand
        sidebarGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto }); // Workspace
        sidebarGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) }); // Nav
        sidebarGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto }); // Providers

        // Brand Header (clean wordmark only — official logo remains on Windows exe/taskbar icon)
        var brandHeader = new TextBlock {
            Text = "Orchestra", FontSize = 16, FontWeight = FontWeights.SemiBold,
            Foreground = TextPrimary, Margin = new Thickness(4, 2, 0, 14)
        };
        Grid.SetRow(brandHeader, 0);
        sidebarGrid.Children.Add(brandHeader);

        // Workspace selector (flat hairline section, no nested box)
        var wsSection = new Border {
            BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 1, 0, 1),
            Padding = new Thickness(0, 11, 0, 12), Margin = new Thickness(0, 0, 0, 14)
        };
        var wsStack = new StackPanel();
        var wsHeader = new DockPanel { Margin = new Thickness(0, 0, 0, 6) };
        var browseBtn = new Button {
            Content = "Cambiar", Style = (Style)FindResource("GhostButton"),
            Padding = new Thickness(6, 2, 6, 2), FontSize = 11
        };
        browseBtn.Click += delegate { PickWorkspaceFolder(); };
        DockPanel.SetDock(browseBtn, Dock.Right);
        wsHeader.Children.Add(browseBtn);
        wsHeader.Children.Add(new TextBlock {
            Text = "PROYECTO", FontSize = 10, FontWeight = FontWeights.SemiBold,
            Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(2, 0, 0, 0)
        });
        wsStack.Children.Add(wsHeader);

        folderBox = new TextBox {
            Text = initialFolder, Style = (Style)FindResource("DarkTextBox"),
            FontFamily = new FontFamily("Consolas"), FontSize = 11, Padding = new Thickness(7, 5, 7, 5),
            ToolTip = "Carpeta raíz del proyecto donde operan los agentes"
        };
        folderBox.TextChanged += delegate {
            pendingPlan = null;
            activeSessionId = null;
            activeTurns.Clear();
            if (runPlanHeaderBtn != null) runPlanHeaderBtn.Visibility = Visibility.Collapsed;
            if (newSessionBtn != null) newSessionBtn.Visibility = Visibility.Collapsed;
            if (currentMode == WorkspaceMode.Run && headerSubtitle != null) headerSubtitle.Text = "";
            if (footerPathText != null) footerPathText.Text = folderBox.Text;
        };
        wsStack.Children.Add(folderBox);
        wsSection.Child = wsStack;
        Grid.SetRow(wsSection, 1);
        sidebarGrid.Children.Add(wsSection);
        editingControls.Add(browseBtn);
        editingControls.Add(folderBox);

        // Navigation modes (clean typography, no decorative Unicode glyphs)
        var navContainer = new StackPanel();
        navContainer.Children.Add(new TextBlock {
            Text = "TRABAJO", FontSize = 10, FontWeight = FontWeights.SemiBold,
            Foreground = TextMuted, Margin = new Thickness(10, 0, 0, 5)
        });
        AddNavButton(navContainer, WorkspaceMode.Run, "Ejecutar");
        AddNavButton(navContainer, WorkspaceMode.Agora, "Ágora");
        AddNavButton(navContainer, WorkspaceMode.Plan, "Planificar");
        AddNavButton(navContainer, WorkspaceMode.Parallel, "En paralelo");

        navContainer.Children.Add(new TextBlock {
            Text = "INSPECCIÓN", FontSize = 10, FontWeight = FontWeights.SemiBold,
            Foreground = TextMuted, Margin = new Thickness(10, 16, 0, 5)
        });
        AddNavButton(navContainer, WorkspaceMode.Sessions, "Sesiones");
        AddNavButton(navContainer, WorkspaceMode.Memory, "Memoria");
        AddNavButton(navContainer, WorkspaceMode.Validate, "Validar Rust");
        Grid.SetRow(navContainer, 2);
        sidebarGrid.Children.Add(navContainer);

        // Providers status section at bottom of sidebar (flat hairline rows)
        var provContainer = new Border {
            BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 1, 0, 0),
            Padding = new Thickness(0, 11, 0, 0), Margin = new Thickness(0, 10, 0, 0)
        };
        var provStack = new StackPanel();
        var provHeader = new DockPanel { Margin = new Thickness(2, 0, 0, 6) };
        detectBtn = new Button {
            Content = "Detectar", Style = (Style)FindResource("GhostButton"),
            Padding = new Thickness(6, 2, 6, 2), FontSize = 11
        };
        detectBtn.Click += delegate { TriggerDetect(); };
        DockPanel.SetDock(detectBtn, Dock.Right);
        provHeader.Children.Add(detectBtn);
        provHeader.Children.Add(new TextBlock {
            Text = "PROVEEDORES", FontSize = 10, FontWeight = FontWeights.SemiBold,
            Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center
        });
        provStack.Children.Add(provHeader);
        editingControls.Add(detectBtn);

        AddProviderCard(provStack, "codex", "Codex", AccentEmerald);
        AddProviderCard(provStack, "claude", "Claude", AccentAmber);
        AddProviderCard(provStack, "antigravity", "Antigravity", AccentFuchsia);

        provContainer.Child = provStack;
        Grid.SetRow(provContainer, 3);
        sidebarGrid.Children.Add(provContainer);

        sidebarBorder.Child = sidebarGrid;
        Grid.SetColumn(sidebarBorder, 0);
        rootGrid.Children.Add(sidebarBorder);

        // ================= MAIN WORKSPACE AREA =================
        var mainGrid = new Grid();
        mainGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(52) }); // Top Header
        mainGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) }); // Canvas
        mainGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto }); // Composer
        mainGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(26) }); // Status bar

        // Top Header Bar (compact single-line toolbar)
        var topHeader = new Border {
            Background = BgWindow, BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 0, 0, 1),
            Padding = new Thickness(22, 0, 22, 0)
        };
        var headerDock = new DockPanel();

        var controlsRow = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };

        var agentPanel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 12, 0) };
        agentLabel = new TextBlock { Text = "Proveedor", FontSize = 11.5, Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 6, 0) };
        agentCombo = new ComboBox { Width = 118, Style = (Style)FindResource("DarkComboBox") };
        foreach (string item in new[] { "Automático", "Codex", "Claude", "Antigravity" }) agentCombo.Items.Add(item);
        agentCombo.SelectedIndex = 0;
        agentPanel.Children.Add(agentLabel);
        agentPanel.Children.Add(agentCombo);
        controlsRow.Children.Add(agentPanel);
        agentPanelHost = agentPanel;
        editingControls.Add(agentCombo);

        policyPanel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 12, 0) };
        policyPanel.Children.Add(new TextBlock { Text = "Permisos", FontSize = 11.5, Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 6, 0) });
        policyCombo = new ComboBox { Width = 134, Style = (Style)FindResource("DarkComboBox") };
        policyCombo.Items.Add("Solo lectura");
        policyCombo.Items.Add("Permitir cambios");
        policyCombo.SelectedIndex = 0;
        policyPanel.Children.Add(policyCombo);
        controlsRow.Children.Add(policyPanel);
        editingControls.Add(policyCombo);

        roundsPanel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 12, 0), Visibility = Visibility.Collapsed };
        roundsPanel.Children.Add(new TextBlock { Text = "Rondas", FontSize = 11.5, Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 6, 0) });
        roundsCombo = new ComboBox { Width = 90, Style = (Style)FindResource("DarkComboBox") };
        roundsCombo.Items.Add("1 ronda");
        roundsCombo.Items.Add("2 rondas");
        roundsCombo.Items.Add("3 rondas");
        roundsCombo.SelectedIndex = 1;
        roundsPanel.Children.Add(roundsCombo);
        controlsRow.Children.Add(roundsPanel);
        editingControls.Add(roundsCombo);

        perAgentPanel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 12, 0), Visibility = Visibility.Collapsed };
        perAgentPanel.Children.Add(new TextBlock { Text = "Máx. / agente", FontSize = 11.5, Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 6, 0) });
        perAgentCombo = new ComboBox { Width = 58, Style = (Style)FindResource("DarkComboBox"), ToolTip = "Conversaciones simultáneas como máximo en cada proveedor." };
        perAgentCombo.Items.Add("1");
        perAgentCombo.Items.Add("2");
        perAgentCombo.Items.Add("3");
        perAgentCombo.SelectedIndex = 1;
        perAgentPanel.Children.Add(perAgentCombo);
        controlsRow.Children.Add(perAgentPanel);
        editingControls.Add(perAgentCombo);

        runPlanHeaderBtn = new Button {
            Content = "Ejecutar plan", Style = (Style)FindResource("PrimaryButton"),
            Padding = new Thickness(12, 5, 12, 5), FontSize = 12, Margin = new Thickness(0, 0, 4, 0),
            Visibility = Visibility.Collapsed
        };
        runPlanHeaderBtn.Click += delegate { TriggerRunPlan(); };
        controlsRow.Children.Add(runPlanHeaderBtn);
        editingControls.Add(runPlanHeaderBtn);

        newSessionBtn = new Button {
            Content = "Nueva sesión", Style = (Style)FindResource("ModernButton"),
            Padding = new Thickness(10, 4, 10, 4), FontSize = 11.5, Margin = new Thickness(0, 0, 4, 0),
            Visibility = Visibility.Collapsed
        };
        newSessionBtn.Click += delegate { StartNewSession(); };
        controlsRow.Children.Add(newSessionBtn);
        editingControls.Add(newSessionBtn);

        DockPanel.SetDock(controlsRow, Dock.Right);
        headerDock.Children.Add(controlsRow);

        var titleStack = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 14, 0) };
        headerTitle = new TextBlock { Text = "Ejecutar", FontSize = 15, FontWeight = FontWeights.SemiBold, Foreground = TextPrimary, VerticalAlignment = VerticalAlignment.Center };
        headerSubtitle = new TextBlock { Text = "", FontSize = 11.5, Foreground = TextMuted, Margin = new Thickness(10, 1, 0, 0), VerticalAlignment = VerticalAlignment.Center, TextTrimming = TextTrimming.CharacterEllipsis };
        titleStack.Children.Add(headerTitle);
        titleStack.Children.Add(headerSubtitle);
        headerDock.Children.Add(titleStack);

        topHeader.Child = headerDock;
        Grid.SetRow(topHeader, 0);
        mainGrid.Children.Add(topHeader);

        // Flat editor-style sub-toolbar (Vista / Registro + Copiar) + frameless canvas
        var bodyGrid = new Grid();
        bodyGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(36) });
        bodyGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        var tabBarBorder = new Border {
            Background = BgWindow, BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 0, 0, 1),
            Padding = new Thickness(22, 0, 22, 0)
        };
        var tabBar = new DockPanel();
        copyBtn = new Button {
            Content = "Copiar", Style = (Style)FindResource("GhostButton"),
            Padding = new Thickness(8, 3, 8, 3), FontSize = 11.5, VerticalAlignment = VerticalAlignment.Center
        };
        copyBtn.Click += delegate {
            string text = showingLogs ? logTextBox.Text : plainOutput.ToString();
            if (!String.IsNullOrEmpty(text)) {
                try { Clipboard.SetText(text); SetStatus("Copiado al portapapeles.", AccentEmerald); }
                catch { }
            }
        };
        DockPanel.SetDock(copyBtn, Dock.Right);
        tabBar.Children.Add(copyBtn);

        var tabPillStack = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Stretch };
        viewTabBtn = CreateSubTabButton("Vista", true);
        logTabBtn = CreateSubTabButton("Registro", false);
        viewTabBtn.Click += delegate { SetOutputTab(false); };
        logTabBtn.Click += delegate { SetOutputTab(true); };
        tabPillStack.Children.Add(viewTabBtn);
        tabPillStack.Children.Add(logTabBtn);
        tabBar.Children.Add(tabPillStack);
        tabBarBorder.Child = tabBar;

        Grid.SetRow(tabBarBorder, 0);
        bodyGrid.Children.Add(tabBarBorder);

        var viewsGrid = new Grid { Background = BgWindow };

        canvasStack = new StackPanel { Margin = new Thickness(24, 18, 24, 20) };
        canvasScroll = new ScrollViewer {
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            Content = canvasStack
        };

        logTextBox = new TextBox {
            IsReadOnly = true, AcceptsReturn = true, TextWrapping = TextWrapping.Wrap,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Background = BgConsole, Foreground = Brush("#27272A"),
            BorderThickness = new Thickness(0), Padding = new Thickness(22, 14, 22, 14),
            FontFamily = new FontFamily("Consolas"), FontSize = 12,
            Visibility = Visibility.Collapsed
        };

        viewsGrid.Children.Add(canvasScroll);
        viewsGrid.Children.Add(logTextBox);
        Grid.SetRow(viewsGrid, 1);
        bodyGrid.Children.Add(viewsGrid);

        Grid.SetRow(bodyGrid, 1);
        mainGrid.Children.Add(bodyGrid);

        // Bottom Composer Dock (flat top hairline, single focused input)
        composerCard = new Border {
            Background = BgSidebar, BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 1, 0, 0),
            Padding = new Thickness(22, 12, 22, 12)
        };
        var composerStack = new StackPanel();
        var inputFrame = new Border {
            Background = BgWindow, BorderBrush = BorderAccent, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(6), Padding = new Thickness(10, 8, 10, 8)
        };
        promptBox = new TextBox {
            Text = "Describe la estructura del proyecto sin modificar archivos.",
            AcceptsReturn = true, TextWrapping = TextWrapping.Wrap,
            MinHeight = 54, MaxHeight = 136,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Background = Brushes.Transparent, Foreground = TextPrimary, CaretBrush = TextPrimary,
            SelectionBrush = Brush("#D4D4D8"), BorderThickness = new Thickness(0),
            FontFamily = new FontFamily("Segoe UI"), FontSize = 13
        };
        promptBox.GotKeyboardFocus += delegate { inputFrame.BorderBrush = Brush("#18181B"); };
        promptBox.LostKeyboardFocus += delegate { inputFrame.BorderBrush = BorderAccent; };
        promptBox.KeyDown += delegate(object sender, KeyEventArgs e) {
            if (e.Key == Key.Enter && (Keyboard.Modifiers & ModifierKeys.Control) == ModifierKeys.Control) {
                e.Handled = true;
                TriggerPrimaryAction();
            }
        };
        inputFrame.Child = promptBox;
        composerStack.Children.Add(inputFrame);
        editingControls.Add(promptBox);

        var composerFooter = new DockPanel { Margin = new Thickness(0, 9, 0, 0) };
        var actionButtons = new StackPanel { Orientation = Orientation.Horizontal };

        stopBtn = new Button {
            Content = "Detener", Style = (Style)FindResource("DangerButton"),
            Padding = new Thickness(13, 6, 13, 6), Margin = new Thickness(0, 0, 8, 0),
            IsEnabled = false, Visibility = Visibility.Collapsed
        };
        stopBtn.Click += async delegate { await StopAsync(); };

        primaryCta = new Button {
            Content = "Ejecutar", Style = (Style)FindResource("PrimaryButton"),
            Padding = new Thickness(16, 6, 16, 6)
        };
        primaryCta.Click += delegate { TriggerPrimaryAction(); };

        actionButtons.Children.Add(stopBtn);
        actionButtons.Children.Add(primaryCta);
        DockPanel.SetDock(actionButtons, Dock.Right);
        composerFooter.Children.Add(actionButtons);
        editingControls.Add(primaryCta);

        var hintText = new TextBlock {
            Text = "Ctrl+Enter para enviar",
            FontSize = 11, Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center
        };
        composerFooter.Children.Add(hintText);

        composerStack.Children.Add(composerFooter);
        composerCard.Child = composerStack;
        Grid.SetRow(composerCard, 2);
        mainGrid.Children.Add(composerCard);

        // Slim Status Bar
        var statusBar = new Border {
            Background = BgSidebar, BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 1, 0, 0),
            Padding = new Thickness(22, 0, 22, 0)
        };
        var statusDock = new DockPanel();
        footerPathText = new TextBlock {
            Text = initialFolder, FontFamily = new FontFamily("Consolas"), FontSize = 10.5, Foreground = TextMuted,
            VerticalAlignment = VerticalAlignment.Center, TextTrimming = TextTrimming.CharacterEllipsis,
            MaxWidth = 440
        };
        DockPanel.SetDock(footerPathText, Dock.Right);
        statusDock.Children.Add(footerPathText);

        var statusLeft = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        statusDot = new Ellipse { Width = 6, Height = 6, Fill = AccentEmerald, Margin = new Thickness(0, 0, 8, 0) };
        statusText = new TextBlock { Text = "Listo", FontSize = 11, Foreground = TextSecondary };
        statusLeft.Children.Add(statusDot);
        statusLeft.Children.Add(statusText);
        statusDock.Children.Add(statusLeft);

        statusBar.Child = statusDock;
        Grid.SetRow(statusBar, 3);
        mainGrid.Children.Add(statusBar);

        Grid.SetColumn(mainGrid, 1);
        rootGrid.Children.Add(mainGrid);
        Content = rootGrid;
    }

    private void AddNavButton(StackPanel parent, WorkspaceMode mode, string label)
    {
        var btn = new Button { Content = label, Style = (Style)FindResource("NavButton") };
        btn.Click += delegate {
            SwitchMode(mode);
            if (mode == WorkspaceMode.Sessions) TriggerSessions();
            else if (mode == WorkspaceMode.Memory) TriggerMemory();
            else if (mode == WorkspaceMode.Validate) TriggerValidate();
        };
        navButtons[mode] = btn;
        parent.Children.Add(btn);
        editingControls.Add(btn);
    }

    private void AddProviderCard(StackPanel parent, string key, string label, SolidColorBrush brandColor)
    {
        var row = new Border {
            Background = Brushes.Transparent, Padding = new Thickness(2, 5, 0, 5)
        };
        var dock = new DockPanel();
        var loginBtn = new Button {
            Content = "Login", Style = (Style)FindResource("ModernButton"),
            Padding = new Thickness(8, 2, 8, 2), FontSize = 10.5, VerticalAlignment = VerticalAlignment.Center
        };
        loginBtn.Click += delegate {
            if (providerBadges[key].Installed == false) TriggerInstall(key);
            else LaunchOfficialLogin(key);
        };
        DockPanel.SetDock(loginBtn, Dock.Right);
        dock.Children.Add(loginBtn);
        editingControls.Add(loginBtn);

        var left = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        var dot = new Ellipse { Width = 6, Height = 6, Fill = TextMuted, Margin = new Thickness(0, 0, 8, 0), VerticalAlignment = VerticalAlignment.Center };
        var info = new StackPanel();
        info.Children.Add(new TextBlock { Text = label, FontSize = 12, FontWeight = FontWeights.Medium, Foreground = TextPrimary });
        var sub = new TextBlock { Text = "Sin comprobar", FontSize = 10.5, Foreground = TextMuted };
        info.Children.Add(sub);
        left.Children.Add(dot);
        left.Children.Add(info);
        dock.Children.Add(left);
        row.Child = dock;

        providerBadges[key] = new ProviderBadge { Dot = dot, Subtitle = sub, BrandBrush = brandColor, Action = loginBtn };
        parent.Children.Add(row);
    }

    private Button CreateSubTabButton(string text, bool active)
    {
        var btn = new Button {
            Content = text, Padding = new Thickness(2, 0, 2, 0), Margin = new Thickness(0, 0, 18, 0),
            FontSize = 12, Cursor = Cursors.Hand,
            BorderThickness = new Thickness(0, 0, 0, active ? 2 : 0),
            BorderBrush = active ? TextPrimary : Brushes.Transparent,
            Foreground = active ? TextPrimary : TextMuted,
            Background = Brushes.Transparent,
            FontWeight = active ? FontWeights.SemiBold : FontWeights.Normal
        };
        btn.Template = CreateUnderlineTabTemplate();
        return btn;
    }

    private static ControlTemplate CreateUnderlineTabTemplate()
    {
        return (ControlTemplate)XamlReader.Parse(@"
<ControlTemplate xmlns=""http://schemas.microsoft.com/winfx/2006/xaml/presentation"" TargetType=""Button"">
    <Border Background=""Transparent"" BorderBrush=""{TemplateBinding BorderBrush}""
            BorderThickness=""{TemplateBinding BorderThickness}"" Padding=""{TemplateBinding Padding}"">
        <ContentPresenter HorizontalAlignment=""Center"" VerticalAlignment=""Center""/>
    </Border>
</ControlTemplate>");
    }

    internal void SwitchMode(WorkspaceMode mode)
    {
        currentMode = mode;
        foreach (var kv in navButtons) {
            kv.Value.Style = (Style)FindResource(kv.Key == mode ? "NavButtonActive" : "NavButton");
        }

        bool needsComposer = mode == WorkspaceMode.Run || mode == WorkspaceMode.Agora || mode == WorkspaceMode.Plan || mode == WorkspaceMode.Parallel;
        composerCard.Visibility = needsComposer ? Visibility.Visible : Visibility.Collapsed;
        roundsPanel.Visibility = mode == WorkspaceMode.Agora ? Visibility.Visible : Visibility.Collapsed;
        policyPanel.Visibility = (mode == WorkspaceMode.Run || mode == WorkspaceMode.Plan || mode == WorkspaceMode.Parallel) ? Visibility.Visible : Visibility.Collapsed;
        perAgentPanel.Visibility = mode == WorkspaceMode.Parallel ? Visibility.Visible : Visibility.Collapsed;
        // In parallel mode the router picks the agent of each conversation.
        agentPanelHost.Visibility = mode == WorkspaceMode.Parallel ? Visibility.Collapsed : Visibility.Visible;
        agentLabel.Text = mode == WorkspaceMode.Agora ? "Moderador" : "Proveedor";
        runPlanHeaderBtn.Visibility = (mode == WorkspaceMode.Plan && pendingPlan != null) ? Visibility.Visible : Visibility.Collapsed;
        newSessionBtn.Visibility = (mode == WorkspaceMode.Run && !String.IsNullOrEmpty(activeSessionId)) ? Visibility.Visible : Visibility.Collapsed;

        primaryCta.Style = (Style)FindResource("PrimaryButton");
        switch (mode) {
            case WorkspaceMode.Run:
                headerTitle.Text = "Ejecutar";
                headerSubtitle.Text = String.IsNullOrEmpty(activeSessionId) ? "" : ("Sesión " + ShortId(activeSessionId));
                primaryCta.Content = "Ejecutar";
                break;
            case WorkspaceMode.Agora:
                headerTitle.Text = "Ágora";
                headerSubtitle.Text = "Solo lectura";
                primaryCta.Content = "Iniciar debate";
                break;
            case WorkspaceMode.Plan:
                headerTitle.Text = "Planificar";
                headerSubtitle.Text = "DAG en solo lectura";
                primaryCta.Content = "Generar plan";
                break;
            case WorkspaceMode.Parallel:
                headerTitle.Text = "En paralelo";
                headerSubtitle.Text = "Una petición por línea";
                primaryCta.Content = "Lanzar lote";
                break;
            case WorkspaceMode.Sessions:
                headerTitle.Text = "Sesiones";
                headerSubtitle.Text = "";
                break;
            case WorkspaceMode.Memory:
                headerTitle.Text = "Memoria";
                headerSubtitle.Text = "memory_summary.md";
                break;
            case WorkspaceMode.Validate:
                headerTitle.Text = "Validar Rust";
                headerSubtitle.Text = "check · test · clippy";
                break;
        }
        SetOutputTab(false);
    }

    private void SetOutputTab(bool logs)
    {
        showingLogs = logs;
        canvasScroll.Visibility = logs ? Visibility.Collapsed : Visibility.Visible;
        logTextBox.Visibility = logs ? Visibility.Visible : Visibility.Collapsed;
        viewTabBtn.BorderThickness = new Thickness(0, 0, 0, logs ? 0 : 2);
        viewTabBtn.BorderBrush = logs ? Brushes.Transparent : TextPrimary;
        viewTabBtn.Foreground = logs ? TextMuted : TextPrimary;
        viewTabBtn.FontWeight = logs ? FontWeights.Normal : FontWeights.SemiBold;
        logTabBtn.BorderThickness = new Thickness(0, 0, 0, logs ? 2 : 0);
        logTabBtn.BorderBrush = logs ? TextPrimary : Brushes.Transparent;
        logTabBtn.Foreground = logs ? TextPrimary : TextMuted;
        logTabBtn.FontWeight = logs ? FontWeights.SemiBold : FontWeights.Normal;
    }

    internal void TriggerPrimaryAction()
    {
        if (!CurrentOperation.IsCompleted) return;
        try {
            if (currentMode == WorkspaceMode.Run) CurrentOperation = ExecuteAsync("run", TaskArguments(false), true);
            else if (currentMode == WorkspaceMode.Agora) CurrentOperation = ExecuteAsync("agora", AgoraArguments(), false);
            else if (currentMode == WorkspaceMode.Plan) CurrentOperation = ExecuteAsync("plan", TaskArguments(true), false);
            else if (currentMode == WorkspaceMode.Parallel) CurrentOperation = ExecuteAsync("parallel", ParallelArguments(), false);
        } catch (Exception error) {
            SetStatus(error.Message, AccentAmber);
        }
    }

    internal void TriggerDetect()
    {
        if (!CurrentOperation.IsCompleted) return;
        CurrentOperation = ExecuteAsync("detect", new List<string> { "detect", "--json" }, false);
    }

    internal string ProviderActionText(string key) { return providerBadges[key].Action.Content.ToString(); }
    internal bool HasProviderCard(string key) { return providerBadges.ContainsKey(key); }
    internal Color ProviderDotColor(string key) { return ((SolidColorBrush)providerBadges[key].Dot.Fill).Color; }
    internal string LastLoginUrl { get; private set; }

    internal void TriggerInstall(string key)
    {
        if (!CurrentOperation.IsCompleted) return;
        CurrentOperation = InstallProviderAsync(key);
    }

    internal void TriggerLogin(string key)
    {
        if (!CurrentOperation.IsCompleted) return;
        LaunchOfficialLogin(key);
    }

    internal static ProcessStartInfo OfficialInstallerStartInfo(string key)
    {
        if (key != "codex" && key != "claude" && key != "antigravity") throw new ArgumentException("Proveedor desconocido.");
        string script = System.IO.Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "Install-Provider.ps1");
        if (!File.Exists(script)) throw new FileNotFoundException("Falta Install-Provider.ps1 junto al lanzador.");
        return new ProcessStartInfo(
            System.IO.Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System), @"WindowsPowerShell\v1.0\powershell.exe"),
            "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File " + OrchestraDesktop.Quote(script) + " -Provider " + key);
    }

    private static void RefreshProcessPath()
    {
        string paths = String.Join(";", new[] {
            Environment.GetEnvironmentVariable("Path", EnvironmentVariableTarget.Machine),
            Environment.GetEnvironmentVariable("Path", EnvironmentVariableTarget.User),
            Environment.GetEnvironmentVariable("Path"),
            System.IO.Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".local", "bin"),
            System.IO.Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "npm")
        });
        Environment.SetEnvironmentVariable("Path", String.Join(";", Environment.ExpandEnvironmentVariables(paths)
            .Split(';').Where(p => !String.IsNullOrWhiteSpace(p)).Distinct(StringComparer.OrdinalIgnoreCase)));
    }

    private async Task InstallProviderAsync(string key)
    {
        try {
            if (!providerBadges.ContainsKey(key)) throw new ArgumentException("Proveedor desconocido.");
            RefreshProcessPath();
            var info = installerStartInfo(key);
            // Installers run outside the project so npm cannot consume project configuration.
            info.WorkingDirectory = System.IO.Path.GetTempPath();
            bool ok = await ExecuteAsync("install", new List<string>(), false, info);
            if (!ok) return;
            string installLog = LogText;
            RefreshProcessPath();
            bool detected = await ExecuteAsync("detect", new List<string> { "detect", "--json" }, false);
            logTextBox.AppendText("\nINSTALACIÓN\n" + installLog);
            if (detected && providerBadges[key].Installed == true)
                SetStatus("Instalado: " + key + ". Pulsa Login para iniciar sesión.", AccentEmerald);
            else {
                SetStatus("El instalador terminó, pero no se detecta " + key + ". Revisa el Registro.", AccentRose);
                SetOutputTab(true);
            }
        } catch (Exception error) {
            logTextBox.AppendText(error.Message + Environment.NewLine);
            SetStatus("Error de instalación: " + error.Message, AccentRose);
            SetOutputTab(true);
        }
    }

    internal void TriggerRunPlan()
    {
        if (!CurrentOperation.IsCompleted) return;
        try { CurrentOperation = ExecuteAsync("run-plan", PlanArguments(), false); }
        catch (Exception error) { SetStatus(error.Message, AccentAmber); }
    }

    internal void TriggerSessions()
    {
        if (!CurrentOperation.IsCompleted) return;
        CurrentOperation = ExecuteAsync("sessions", new List<string> { "sessions", "--json" }, false);
    }

    internal void TriggerMemory()
    {
        if (!CurrentOperation.IsCompleted) return;
        CurrentOperation = ExecuteAsync("memory", new List<string> { "memory", "summary" }, false);
    }

    internal void TriggerValidate()
    {
        if (!CurrentOperation.IsCompleted) return;
        try {
            if (!File.Exists(System.IO.Path.Combine(folderBox.Text, "Cargo.toml")))
                throw new InvalidOperationException("Validar Rust necesita un proyecto con Cargo.toml.");
            CurrentOperation = ExecuteAsync("validate", new List<string> { "validate", "--toolchain", "stable-x86_64-pc-windows-gnu" }, false);
        } catch (Exception error) {
            SetStatus(error.Message, AccentAmber);
        }
    }

    internal void StartNewSession()
    {
        if (!CurrentOperation.IsCompleted) return;
        activeSessionId = null;
        pendingSessionId = null;
        activeSessionAgent = null;
        activeTurns.Clear();
        newSessionBtn.Visibility = Visibility.Collapsed;
        if (currentMode == WorkspaceMode.Run) headerSubtitle.Text = "";
        ShowWelcomeCard();
        SetStatus("Nueva sesión lista.", AccentEmerald);
    }

    internal bool TriggerOpenSession(string id)
    {
        var match = loadedSessions.FirstOrDefault(s => String.Equals(Value(s, "id"), id, StringComparison.OrdinalIgnoreCase));
        if (match == null) return false;
        OpenSession(match);
        return true;
    }

    private void OpenSession(Dictionary<string, object> row)
    {
        string id = Value(row, "id");
        if (String.IsNullOrEmpty(id)) return;
        activeSessionId = id;
        activeSessionAgent = Value(row, "active_agent");
        activeTurns.Clear();
        object turnsObj;
        if (row.TryGetValue("turns", out turnsObj) && turnsObj is object[]) {
            foreach (Dictionary<string, object> t in (object[])turnsObj) {
                activeTurns.Add(new SessionTurnView {
                    Agent = Value(t, "agent"),
                    Prompt = Value(t, "prompt"),
                    Response = Value(t, "response")
                });
            }
        }
        SwitchMode(WorkspaceMode.Run);
        RenderActiveSessionHistory();
        SetStatus("Sesión " + ShortId(id) + " cargada (" + activeTurns.Count + " turnos).", AccentEmerald);
    }

    private void RenderActiveSessionHistory()
    {
        canvasStack.Children.Clear();
        canvasScroll.ScrollToTop();
        var summary = new StringBuilder();
        foreach (var turn in activeTurns) {
            AddConversationTurnBlock(turn.Prompt, turn.Agent, turn.Response);
            summary.AppendLine("> " + turn.Prompt);
            summary.AppendLine(turn.Response);
            summary.AppendLine();
        }
        plainOutput.Clear();
        plainOutput.Append(summary.ToString());
        canvasScroll.ScrollToEnd();
    }

    private void AddConversationTurnBlock(string userPrompt, string agentName, string responseText)
    {
        if (!String.IsNullOrEmpty(userPrompt)) {
            var qBorder = new Border {
                Background = BgSurface, BorderBrush = BorderSubtle, BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(6), Padding = new Thickness(12, 8, 12, 8),
                Margin = new Thickness(0, 0, 0, 10)
            };
            var qStack = new StackPanel();
            qStack.Children.Add(CreateSectionHeader("TÚ", TextMuted));
            var qText = CreateSelectableText(userPrompt, false);
            qText.Margin = new Thickness(0, 3, 0, 0);
            qStack.Children.Add(qText);
            qBorder.Child = qStack;
            canvasStack.Children.Add(qBorder);
        }
        var aBorder = new Border {
            BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 0, 0, 1),
            Padding = new Thickness(0, 0, 0, 14), Margin = new Thickness(0, 0, 0, 14)
        };
        var aStack = new StackPanel();
        string who = String.IsNullOrEmpty(agentName) ? "agente" : agentName;
        aStack.Children.Add(CreateDotLabel(who, ProviderBrush(who), true));
        var aText = CreateSelectableText(responseText ?? "", false);
        aText.Margin = new Thickness(0, 6, 0, 0);
        aStack.Children.Add(aText);
        aBorder.Child = aStack;
        canvasStack.Children.Add(aBorder);
    }

    private static string ShortId(string id)
    {
        return String.IsNullOrEmpty(id) ? "" : (id.Length > 8 ? id.Substring(0, 8) : id);
    }

    private List<string> TaskArguments(bool planning)
    {
        if (String.IsNullOrWhiteSpace(promptBox.Text)) throw new InvalidOperationException("Escribe una instrucción primero.");
        var args = new List<string> { planning ? "plan" : "run" };
        if (agentCombo.SelectedIndex > 0) { args.Add("--agent"); args.Add(agentCombo.SelectedItem.ToString().ToLowerInvariant()); }
        if (!planning) {
            args.Add("--json-events");
            args.Add("--timeout"); args.Add("300");
            args.Add("--sandbox"); args.Add(policyCombo.SelectedIndex == 0 ? "read-only" : "workspace-write");
            if (!String.IsNullOrEmpty(activeSessionId)) {
                args.Add("--session");
                args.Add(activeSessionId);
            }
            currentRunPrompt = promptBox.Text;
        }
        args.Add("--");
        args.Add(promptBox.Text);
        return args;
    }

    private List<string> ParallelArguments()
    {
        var prompts = promptBox.Text.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries)
            .Select(l => l.Trim()).Where(l => l.Length > 0).ToList();
        if (prompts.Count == 0) throw new InvalidOperationException("Escribe al menos una conversación (una por línea).");
        var args = new List<string> {
            "parallel", "--events",
            "--concurrency", Math.Min(8, prompts.Count).ToString(),
            "--max-per-agent", perAgentCombo.SelectedItem.ToString(),
            "--retries", "1",
            "--timeout", "300",
            "--sandbox", policyCombo.SelectedIndex == 0 ? "read-only" : "workspace-write"
        };
        if (policyCombo.SelectedIndex != 0) args.Add("--worktrees");
        args.Add("--");
        args.AddRange(prompts);
        return args;
    }

    private List<string> AgoraArguments()
    {
        if (String.IsNullOrWhiteSpace(promptBox.Text)) throw new InvalidOperationException("Escribe una propuesta para debatir en el Ágora.");
        string rounds = (roundsCombo.SelectedIndex + 1).ToString();
        var args = new List<string> { "agora", "--rounds", rounds, "--timeout", "300", "--json" };
        if (agentCombo.SelectedIndex > 0) { args.Add("--moderator"); args.Add(agentCombo.SelectedItem.ToString().ToLowerInvariant()); }
        args.Add("--");
        args.Add(promptBox.Text);
        return args;
    }

    private List<string> PlanArguments()
    {
        if (pendingPlan == null || planFolder != System.IO.Path.GetFullPath(folderBox.Text))
            throw new InvalidOperationException("Primero genera y revisa un plan para esta carpeta.");
        var validated = (Dictionary<string, object>)json.DeserializeObject(pendingPlan);
        var plan = (Dictionary<string, object>)validated["plan"];
        foreach (Dictionary<string, object> task in (object[])plan["tasks"]) {
            task["sandbox"] = policyCombo.SelectedIndex == 0 ? "read-only" : "workspace-write";
            task["timeout_secs"] = 300;
        }
        string directory = System.IO.Path.Combine(planFolder, ".orchestra");
        Directory.CreateDirectory(directory);
        string path = System.IO.Path.Combine(directory, "gui-plan.json");
        File.WriteAllText(path, json.Serialize(validated), new UTF8Encoding(false));
        return new List<string> { "run-plan", "--worktrees", "--concurrency", "2", "--max-per-agent", "2", "--retries", "1", "--events", path };
    }

    /// agy signs in from its own interactive terminal UI (choose Google sign-in), so it gets a
    /// visible console instead of the headless login dialog. It starts in an empty folder owned by
    /// Orchestra so no project is involved in the sign-in.
    private void LaunchAntigravityLogin()
    {
        try {
            string agy = ResolveAntigravityExecutable();
            if (agy == null) throw new FileNotFoundException("No se encontró agy. Pulsa Instalar en la tarjeta de Antigravity.");
            string dir = System.IO.Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Orchestra", "agy-login");
            Directory.CreateDirectory(dir);
            Process.Start(new ProcessStartInfo(agy) { UseShellExecute = true, WorkingDirectory = dir });
            SetStatus("En la ventana de agy elige iniciar sesión con Google. Al terminar, ciérrala y pulsa Detectar.", AccentSky);
        } catch (Exception error) {
            SetStatus("Inicio de sesión de Antigravity: " + error.Message, AccentAmber);
        }
    }

    internal static string ResolveAntigravityExecutable()
    {
        string onPath = ResolveExecutableOnPath("agy");
        if (onPath != null) return onPath;
        string installed = System.IO.Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "agy", "bin", "agy.exe");
        return File.Exists(installed) ? installed : null;
    }

    internal static string ResolveExecutableOnPath(string name)
    {
        string pathEnv = Environment.GetEnvironmentVariable("Path") ?? "";
        string[] exts = { ".exe", ".cmd", ".bat", ".com" };
        foreach (string rawDir in pathEnv.Split(';')) {
            string dir = (rawDir ?? "").Trim();
            if (dir.Length == 0 || !Directory.Exists(dir)) continue;
            foreach (string ext in exts) {
                string candidate = System.IO.Path.Combine(dir, name + ext);
                if (File.Exists(candidate)) return candidate;
            }
        }
        return null;
    }

    internal static ProcessStartInfo OfficialLoginStartInfo(string providerKey)
    {
        if (providerKey != "codex" && providerKey != "claude")
            throw new ArgumentException("Proveedor desconocido.");
        RefreshProcessPath();
        string binary = ResolveExecutableOnPath(providerKey);
        if (String.IsNullOrEmpty(binary))
            throw new FileNotFoundException("No se encontró el ejecutable oficial de " + providerKey + " en PATH.");

        string rawArgs = providerKey == "codex" ? "login" : "auth login";
        bool isBatch = binary.EndsWith(".cmd", StringComparison.OrdinalIgnoreCase)
            || binary.EndsWith(".bat", StringComparison.OrdinalIgnoreCase);

        ProcessStartInfo info;
        if (isBatch) {
            string cmdExe = System.IO.Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System), "cmd.exe");
            string batchCmd = OrchestraDesktop.Quote(binary) + (rawArgs.Length > 0 ? " " + rawArgs : "");
            info = new ProcessStartInfo(cmdExe, "/d /c \"" + batchCmd + "\"");
        } else {
            info = new ProcessStartInfo(binary, rawArgs);
        }
        info.UseShellExecute = false;
        info.CreateNoWindow = true;
        info.RedirectStandardOutput = true;
        info.RedirectStandardError = true;
        info.RedirectStandardInput = true;
        info.StandardOutputEncoding = Encoding.UTF8;
        info.StandardErrorEncoding = Encoding.UTF8;
        return info;
    }

    private void LaunchOfficialLogin(string providerKey)
    {
        if (providerKey == "antigravity") { LaunchAntigravityLogin(); return; }
        try {
            var info = loginStartInfo(providerKey);
            info.UseShellExecute = false;
            info.CreateNoWindow = true;
            info.RedirectStandardOutput = true;
            info.RedirectStandardError = true;
            info.StandardOutputEncoding = Encoding.UTF8;
            info.StandardErrorEncoding = Encoding.UTF8;
            if (String.IsNullOrEmpty(info.WorkingDirectory)) {
                info.WorkingDirectory = Directory.Exists(folderBox.Text)
                    ? folderBox.Text
                    : Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            }

            string displayName = providerKey == "codex" ? "OpenAI Codex" : "Claude Code";

            var dialog = new ProviderLoginDialog(this, providerKey, displayName, info);
            bool? completed = dialog.ShowDialog();
            LastLoginUrl = dialog.DetectedUrl;
            if (completed == true) {
                SetStatus("Comprobando sesión de " + displayName + "…", AccentSky);
                CurrentOperation = ExecuteAsync("detect", new List<string> { "detect", "--json" }, false);
            } else if (!String.IsNullOrEmpty(dialog.ErrorMessage)) {
                SetStatus("Inicio de sesión de " + displayName + ": " + dialog.ErrorMessage, AccentAmber);
            } else {
                SetStatus("Inicio de sesión cancelado.", TextMuted);
            }
        } catch (Exception error) {
            SetStatus("No se pudo iniciar el acceso oficial: " + error.Message, AccentRose);
        }
    }

    internal async Task<bool> ExecuteAsync(string operation, List<string> arguments, bool events, ProcessStartInfo processInfo = null)
    {
        if (running != null) return false;
        bool succeeded = false;
        rawStdout.Clear();
        plainOutput.Clear();
        logTextBox.Clear();
        hasDelta = false;
        cancelled = false;
        pendingSessionId = null;
        if (operation == "plan") { pendingPlan = null; runPlanHeaderBtn.Visibility = Visibility.Collapsed; }
        SetOutputTab(false);

        mapActive = operation == "parallel" || operation == "run-plan";
        if (mapActive) SetupMapCanvas(operation);
        else if (events) SetupStreamingCanvas(operation);
        else SetupRunningCanvas(operation);
        if (operation == "install") SetOutputTab(true);

        try {
            string project = System.IO.Path.GetFullPath(folderBox.Text);
            if (!Directory.Exists(project)) throw new DirectoryNotFoundException("La carpeta de proyecto no existe.");
            if (processInfo == null && !File.Exists(executable)) throw new FileNotFoundException("Falta orchestra.exe junto al lanzador gráfico.");
            var args = new List<string> { "--storage-dir", System.IO.Path.Combine(project, ".orchestra", "sessions") };
            var commandArgs = new List<string>(arguments);
            // Global option placed right after the subcommand, before any `--` separator.
            args.AddRange(commandArgs);
            string commandLine = String.Join(" ", args.Select(OrchestraDesktop.Quote));
            if (commandLine.Length > 30000)
                throw new InvalidOperationException("La tarea es demasiado larga para este lanzador de Windows.");

            if (operation == "detect") RefreshProcessPath();
            var info = processInfo ?? new ProcessStartInfo(executable, commandLine) { WorkingDirectory = project };
            info.UseShellExecute = false;
            info.CreateNoWindow = true;
            info.RedirectStandardOutput = true;
            info.RedirectStandardError = true;
            info.StandardOutputEncoding = Encoding.UTF8;
            info.StandardErrorEncoding = Encoding.UTF8;
            SetRunningState(true, operation);

            using (var job = new ProcessJob())
            using (var process = new Process { StartInfo = info }) {
                running = process;
                processJob = job;
                if (!process.Start()) throw new InvalidOperationException("No se pudo iniciar Orchestra.");
                try { job.Attach(process); }
                catch { process.Kill(); throw; }
                await Task.WhenAll(
                    PumpAsync(process.StandardOutput, events, operation == "install"),
                    PumpAsync(process.StandardError, false, true),
                    Task.Run((Action)process.WaitForExit));
                succeeded = process.ExitCode == 0 && !cancelled;

                if (mapActive) {
                    planMap.Finish(process.ExitCode == 0, cancelled);
                    if (planMap.ReportJson != null) { rawStdout.Clear(); rawStdout.Append(planMap.ReportJson); }
                    // Without any task the CLI failed early: leave the output empty so Registro opens.
                    if (planMap.TaskCount > 0) { plainOutput.Clear(); plainOutput.Append(planMap.SummaryText()); }
                } else if (events && operation == "run" && succeeded) {
                    if (!String.IsNullOrEmpty(pendingSessionId)) {
                        activeSessionId = pendingSessionId;
                        if (currentMode == WorkspaceMode.Run) {
                            headerSubtitle.Text = "Sesión " + ShortId(activeSessionId);
                            newSessionBtn.Visibility = Visibility.Visible;
                        }
                    }
                    if (!String.IsNullOrEmpty(activeSessionId)) {
                        activeTurns.Add(new SessionTurnView {
                            Agent = activeSessionAgent,
                            Prompt = currentRunPrompt ?? "",
                            Response = plainOutput.ToString().TrimEnd()
                        });
                    }
                } else if (!events) {
                    if (operation == "detect" && process.ExitCode == 0) RenderDiagnostics();
                    else if (operation == "sessions" && process.ExitCode == 0) RenderSessions();
                    else if (operation == "plan" && process.ExitCode == 0) RenderPlan();
                    else if (operation == "agora" && process.ExitCode == 0) RenderAgora();
                    else if (operation == "run-plan") RenderPlanResult();
                    else RenderPlainTextResult(operation, rawStdout.ToString(), process.ExitCode == 0);
                }

                if (cancelled) SetStatus("Cancelado. Se ha detenido el árbol de procesos.", AccentAmber);
                else if (process.ExitCode == 0) SetStatus("Completado: " + operation, AccentEmerald);
                else {
                    SetStatus("Ha fallado " + operation + ". Revisa la vista y el Registro.", AccentRose);
                    if (plainOutput.Length == 0) SetOutputTab(true);
                }
            }
        } catch (Exception error) {
            logTextBox.AppendText(error.Message + Environment.NewLine);
            SetStatus("Error: " + error.Message, AccentRose);
            SetOutputTab(true);
        } finally {
            running = null;
            processJob = null;
            mapActive = false;
            SetRunningState(false, operation);
        }
        return succeeded;
    }

    private void SetRunningState(bool active, string operation)
    {
        foreach (UIElement el in editingControls) el.IsEnabled = !active;
        stopBtn.IsEnabled = active;
        stopBtn.Visibility = active ? Visibility.Visible : Visibility.Collapsed;
        if (active) SetStatus(operation == "install" ? "Instalando CLI oficial…" : "Ejecutando " + operation + "…", AccentIndigo);
    }

    private void SetStatus(string message, SolidColorBrush dotColor)
    {
        statusText.Text = message;
        statusDot.Fill = dotColor;
    }

    private async Task PumpAsync(StreamReader reader, bool events, bool diagnostic)
    {
        string line;
        while ((line = await reader.ReadLineAsync()) != null) {
            if (diagnostic) {
                logTextBox.AppendText(line + Environment.NewLine);
                logTextBox.ScrollToEnd();
            } else if (mapActive && planMap != null) {
                if (!planMap.HandleLine(line)) logTextBox.AppendText(line + Environment.NewLine);
            } else if (events) {
                ShowEvent(line);
            } else {
                rawStdout.AppendLine(line);
            }
        }
    }

    private void ShowEvent(string line)
    {
        try {
            var envelope = json.DeserializeObject(line) as Dictionary<string, object>;
            if (envelope != null) {
                string sid = Value(envelope, "session_id");
                if (!String.IsNullOrEmpty(sid)) pendingSessionId = sid;
                string ag = Value(envelope, "agent");
                if (!String.IsNullOrEmpty(ag)) activeSessionAgent = ag;
            }
            var item = envelope != null && envelope.ContainsKey("event") ? envelope["event"] as Dictionary<string, object> : null;
            if (item == null) { logTextBox.AppendText(line + Environment.NewLine); return; }
            string type = Value(item, "type");
            if (type == "text_delta") {
                string chunk = Value(item, "text");
                plainOutput.Append(chunk);
                if (streamTextBox != null) streamTextBox.AppendText(chunk);
                hasDelta = true;
            } else if (type == "message_completed") {
                string tail = (hasDelta ? "" : Value(item, "text")) + Environment.NewLine;
                plainOutput.Append(tail);
                if (streamTextBox != null) streamTextBox.AppendText(tail);
                hasDelta = false;
            } else {
                logTextBox.AppendText(type + ": " + json.Serialize(item) + Environment.NewLine);
            }
            canvasScroll.ScrollToEnd();
        } catch (ArgumentException) {
            logTextBox.AppendText(line + Environment.NewLine);
        }
    }

    // ================= CLEAN EDITORIAL RENDERERS =================

    private void ShowWelcomeCard()
    {
        canvasStack.Children.Clear();
        var stack = new StackPanel { MaxWidth = 680, HorizontalAlignment = HorizontalAlignment.Left, Margin = new Thickness(0, 8, 0, 0) };
        stack.Children.Add(new TextBlock {
            Text = "Orchestra", FontSize = 18, FontWeight = FontWeights.SemiBold, Foreground = TextPrimary
        });
        stack.Children.Add(new TextBlock {
            Text = "Elige un proyecto en la barra lateral, comprueba tus CLI instalados y escribe una instrucción abajo.",
            FontSize = 12.5, Foreground = TextSecondary, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 6, 0, 18)
        });
        AddWelcomeRow(stack, "Ejecutar", "Una tarea con streaming en directo y selección automática de agente.");
        AddWelcomeRow(stack, "Ágora", "Debate por rondas en solo lectura entre todos los agentes disponibles, con síntesis final.");
        AddWelcomeRow(stack, "Planificar", "Plan DAG validado antes de ejecutar cambios aislados en worktrees.");
        AddWelcomeRow(stack, "En paralelo", "Varias conversaciones a la vez repartidas entre proveedores en un mapa en vivo.");
        canvasStack.Children.Add(stack);
    }

    private static void AddWelcomeRow(StackPanel parent, string name, string desc)
    {
        var row = new Border {
            BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 1, 0, 0),
            Padding = new Thickness(0, 10, 0, 10)
        };
        var grid = new Grid();
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(110) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.Children.Add(new TextBlock { Text = name, FontSize = 12.5, FontWeight = FontWeights.SemiBold, Foreground = TextPrimary });
        var d = new TextBlock { Text = desc, FontSize = 12.5, Foreground = TextSecondary, TextWrapping = TextWrapping.Wrap };
        Grid.SetColumn(d, 1);
        grid.Children.Add(d);
        row.Child = grid;
        parent.Children.Add(row);
    }

    private void SetupStreamingCanvas(string operation)
    {
        canvasStack.Children.Clear();
        if (operation == "run" && activeTurns.Count > 0) {
            foreach (var turn in activeTurns) {
                AddConversationTurnBlock(turn.Prompt, turn.Agent, turn.Response);
            }
        }
        var stack = new StackPanel();
        if (operation == "run" && !String.IsNullOrEmpty(currentRunPrompt) && activeTurns.Count > 0) {
            var qBorder = new Border {
                Background = BgSurface, BorderBrush = BorderSubtle, BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(6), Padding = new Thickness(12, 8, 12, 8),
                Margin = new Thickness(0, 0, 0, 10)
            };
            var qStack = new StackPanel();
            qStack.Children.Add(CreateSectionHeader("TÚ", TextMuted));
            var qText = CreateSelectableText(currentRunPrompt, false);
            qText.Margin = new Thickness(0, 3, 0, 0);
            qStack.Children.Add(qText);
            qBorder.Child = qStack;
            stack.Children.Add(qBorder);
        }
        stack.Children.Add(CreateSectionHeader("SALIDA EN DIRECTO", TextMuted));
        streamTextBox = CreateSelectableText("", true);
        streamTextBox.Margin = new Thickness(0, 10, 0, 0);
        stack.Children.Add(streamTextBox);
        canvasStack.Children.Add(stack);
        canvasScroll.ScrollToEnd();
    }

    private void SetupMapCanvas(string operation)
    {
        canvasStack.Children.Clear();
        streamTextBox = null;
        planMap = new PlanMapView(operation == "parallel");
        canvasStack.Children.Add(planMap);
        canvasScroll.ScrollToTop();
    }

    private void SetupRunningCanvas(string operation)
    {
        canvasStack.Children.Clear();
        streamTextBox = null;
        string title = operation == "agora" ? "Debate en curso en el Ágora…"
            : operation == "plan" ? "Generando plan…"
            : operation == "detect" ? "Comprobando proveedores CLI…"
            : operation == "install" ? "Instalando CLI oficial… consulta la pestaña Registro."
            : "Ejecutando " + operation + "…";
        canvasStack.Children.Add(new TextBlock { Text = title, FontSize = 13.5, FontWeight = FontWeights.Medium, Foreground = TextPrimary });
        canvasStack.Children.Add(new TextBlock {
            Text = "El progreso detallado aparece en Registro. Pulsa Detener para cancelar.",
            FontSize = 12, Foreground = TextMuted, Margin = new Thickness(0, 5, 0, 0), TextWrapping = TextWrapping.Wrap
        });
    }

    private void RenderDiagnostics()
    {
        canvasStack.Children.Clear();
        canvasScroll.ScrollToTop();
        try {
            var rows = json.DeserializeObject(rawStdout.ToString()) as object[];
            if (rows == null) return;
            var summary = new StringBuilder("ESTADO DE LOS PROVEEDORES\r\n\r\n");
            canvasStack.Children.Add(CreateSectionHeader("PROVEEDORES DETECTADOS", TextMuted));

            foreach (Dictionary<string, object> row in rows) {
                var availability = (Dictionary<string, object>)row["availability"];
                var auth = (Dictionary<string, object>)row["auth"];
                string displayName = Value(row, "display_name");
                string agentKey = Value(row, "agent").ToLowerInvariant();
                if (String.IsNullOrEmpty(agentKey)) {
                    string lower = displayName.ToLowerInvariant();
                    agentKey = lower.Contains("codex") ? "codex" : lower.Contains("claude") ? "claude"
                        : lower.Contains("antigravity") ? "antigravity" : lower;
                }
                bool installed = Value(availability, "installed") == "True";
                string authState = Value(auth, "status");
                string version = Value(availability, "version");
                string statusLabel = !installed ? "No instalado"
                    : authState == "authenticated" ? "Sesión iniciada"
                    : authState == "unauthenticated" ? "Sin sesión"
                    : "Instalado";
                SolidColorBrush dotColor = !installed ? TextMuted
                    : authState == "authenticated" ? AccentEmerald
                    : authState == "unauthenticated" ? AccentAmber
                    : AccentSky;

                UpdateSidebarBadge(agentKey, installed, statusLabel, version, dotColor);

                summary.AppendLine(displayName + " — " + (installed ? "Instalado" : "No instalado") + " — " + statusLabel);
                if (!String.IsNullOrEmpty(version)) summary.AppendLine("  Versión: " + version);
                summary.AppendLine();

                var item = new Border {
                    BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 0, 0, 1),
                    Padding = new Thickness(0, 12, 0, 12)
                };
                var dock = new DockPanel();
                var right = CreateDotLabel(statusLabel, dotColor, false);
                DockPanel.SetDock(right, Dock.Right);
                dock.Children.Add(right);

                var left = new StackPanel();
                left.Children.Add(new TextBlock { Text = displayName, FontSize = 13.5, FontWeight = FontWeights.SemiBold, Foreground = TextPrimary });
                string detailLine = !installed ? "No encontrado en PATH"
                    : authState == "unknown" ? ("v" + (String.IsNullOrEmpty(version) ? "detectada" : version) + "  ·  El proveedor verifica la sesión al ejecutar")
                    : ("v" + (String.IsNullOrEmpty(version) ? "detectada" : version));
                left.Children.Add(new TextBlock {
                    Text = detailLine,
                    FontFamily = new FontFamily("Consolas"), FontSize = 11.5, Foreground = TextMuted, Margin = new Thickness(0, 3, 0, 0)
                });
                dock.Children.Add(left);
                item.Child = dock;
                canvasStack.Children.Add(item);
            }

            plainOutput.Clear();
            plainOutput.Append(summary.ToString());
        } catch (Exception error) {
            logTextBox.AppendText("No se pudo interpretar el diagnóstico: " + error.Message + Environment.NewLine);
        }
    }

    private void UpdateSidebarBadge(string key, bool installed, string statusLabel, string version, SolidColorBrush dotBrush)
    {
        ProviderBadge badge;
        if (!providerBadges.TryGetValue(key, out badge)) return;
        badge.Dot.Fill = dotBrush;
        badge.Subtitle.Text = installed && !String.IsNullOrEmpty(version) ? statusLabel + " · " + version : statusLabel;
        badge.Subtitle.Foreground = installed ? TextSecondary : TextMuted;
        badge.Installed = installed;
        badge.Action.Content = installed ? "Login" : "Instalar";
        badge.Action.ToolTip = installed ? "Iniciar sesión con el proveedor oficial" : "Instalar la CLI oficial";
    }

    private void RenderAgora()
    {
        canvasStack.Children.Clear();
        canvasScroll.ScrollToTop();
        try {
            var report = (Dictionary<string, object>)json.DeserializeObject(rawStdout.ToString());
            var text = new StringBuilder("ÁGORA MULTIAGENTE\r\n\r\n");
            string proposal = Value(report, "proposal");
            var participants = ((object[])report["participants"]).Cast<string>().ToArray();
            var skipped = (object[])report["skipped_agents"];

            text.AppendLine("Propuesta: " + proposal);
            text.AppendLine("Participantes: " + String.Join(", ", participants));

            // Clean editorial proposal header (no purple box)
            var header = new Border {
                BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 0, 0, 1),
                Padding = new Thickness(0, 0, 0, 14), Margin = new Thickness(0, 0, 0, 6)
            };
            var hStack = new StackPanel();
            hStack.Children.Add(CreateSectionHeader("PROPUESTA", TextMuted));
            hStack.Children.Add(new TextBlock {
                Text = proposal, FontSize = 15, FontWeight = FontWeights.SemiBold,
                Foreground = TextPrimary, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 5, 0, 10)
            });
            var metaRow = new WrapPanel();
            foreach (string p in participants) metaRow.Children.Add(CreateDotLabel(p, ProviderBrush(p), true));
            foreach (Dictionary<string, object> s in skipped) {
                string label = Value(s, "agent") + " omitido (" + Value(s, "reason") + ")";
                text.AppendLine("Omitido: " + label);
                metaRow.Children.Add(CreateDotLabel(label, TextMuted, false));
            }
            hStack.Children.Add(metaRow);
            header.Child = hStack;
            canvasStack.Children.Add(header);
            text.AppendLine();

            // Rounds (clean horizontal rhythm, zero nested boxes)
            foreach (Dictionary<string, object> round in (object[])report["rounds"]) {
                string roundNum = Value(round, "round");
                string kind = Value(round, "kind") == "opening" ? "Posturas iniciales" : "Réplica y debate";
                string roundTitle = "RONDA " + roundNum + " · " + kind.ToUpperInvariant();
                text.AppendLine("=== " + roundTitle + " ===");

                var roundHeading = CreateSectionHeader(roundTitle, TextMuted);
                roundHeading.Margin = new Thickness(0, 16, 0, 6);
                canvasStack.Children.Add(roundHeading);

                foreach (Dictionary<string, object> c in (object[])round["contributions"]) {
                    string who = Value(c, "agent");
                    bool ok = Value(c, "succeeded") == "True";
                    string body = ok ? Value(c, "response").Trim() : ("ERROR: " + Value(c, "error"));
                    text.AppendLine("[" + who + "] " + body);
                    text.AppendLine();

                    SolidColorBrush dot = ok ? ProviderBrush(who) : AccentRose;
                    var row = new Border {
                        BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 1, 0, 0),
                        Padding = new Thickness(0, 11, 0, 12)
                    };
                    var cStack = new StackPanel();
                    cStack.Children.Add(CreateDotLabel(who, dot, true));
                    var tb = CreateSelectableText(body, false);
                    tb.Margin = new Thickness(0, 5, 0, 0);
                    cStack.Children.Add(tb);
                    row.Child = cStack;
                    canvasStack.Children.Add(row);
                }
            }

            // Synthesis (subtle elevated surface with 2px crisp white left rule)
            object synthObj;
            if (report.TryGetValue("synthesis", out synthObj) && synthObj is Dictionary<string, object>) {
                var synth = (Dictionary<string, object>)synthObj;
                string moderator = Value(synth, "moderator");
                string summary = Value(synth, "summary").Trim();
                text.AppendLine("=== SÍNTESIS DEL ÁGORA (Moderador: " + moderator + ") ===");
                text.AppendLine(summary);

                var sStack = new StackPanel();
                var sHead = new DockPanel { Margin = new Thickness(0, 0, 0, 7) };
                var modText = new TextBlock {
                    Text = "Moderador: " + moderator, FontFamily = new FontFamily("Consolas"),
                    FontSize = 11, Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center
                };
                DockPanel.SetDock(modText, Dock.Right);
                sHead.Children.Add(modText);
                sHead.Children.Add(CreateSectionHeader("SÍNTESIS", TextPrimary));
                sStack.Children.Add(sHead);
                sStack.Children.Add(CreateSelectableText(summary, false));

                var synthBlock = new Border {
                    Background = BgSurface, BorderBrush = TextPrimary, BorderThickness = new Thickness(2, 0, 0, 0),
                    Padding = new Thickness(16, 13, 16, 13), Margin = new Thickness(0, 14, 0, 0),
                    Child = sStack
                };
                canvasStack.Children.Add(synthBlock);
            }

            plainOutput.Clear();
            plainOutput.Append(text.ToString());
        } catch (Exception error) {
            logTextBox.AppendText("No se pudo presentar el debate del Ágora: " + error.Message + Environment.NewLine);
        }
    }

    private void RenderPlan()
    {
        canvasStack.Children.Clear();
        canvasScroll.ScrollToTop();
        try {
            var validated = (Dictionary<string, object>)json.DeserializeObject(rawStdout.ToString());
            var plan = (Dictionary<string, object>)validated["plan"];
            string goal = Value(plan, "goal");
            var text = new StringBuilder("PLAN VALIDADO\r\n\r\n" + goal + "\r\n\r\n");

            var header = new Border {
                BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 0, 0, 1),
                Padding = new Thickness(0, 0, 0, 12), Margin = new Thickness(0, 0, 0, 4)
            };
            var gStack = new StackPanel();
            gStack.Children.Add(CreateSectionHeader("PLAN VALIDADO", TextMuted));
            gStack.Children.Add(new TextBlock {
                Text = goal, FontSize = 15, FontWeight = FontWeights.SemiBold,
                Foreground = TextPrimary, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 5, 0, 0)
            });
            header.Child = gStack;
            canvasStack.Children.Add(header);

            foreach (Dictionary<string, object> task in (object[])plan["tasks"]) {
                string id = Value(task, "id");
                string title = Value(task, "title");
                string desc = Value(task, "description");
                text.AppendLine(id + " · " + title);
                text.AppendLine(desc);

                var row = new Border {
                    BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 0, 0, 1),
                    Padding = new Thickness(0, 12, 0, 12)
                };
                var tStack = new StackPanel();
                var titleRow = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 5) };
                titleRow.Children.Add(new TextBlock {
                    Text = id, FontFamily = new FontFamily("Consolas"), FontSize = 12,
                    FontWeight = FontWeights.SemiBold, Foreground = TextMuted,
                    VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 10, 0)
                });
                titleRow.Children.Add(new TextBlock {
                    Text = title, FontSize = 13.5, FontWeight = FontWeights.SemiBold,
                    Foreground = TextPrimary, VerticalAlignment = VerticalAlignment.Center
                });
                tStack.Children.Add(titleRow);
                tStack.Children.Add(CreateSelectableText(desc, false));

                var deps = (object[])task["dependencies"];
                if (deps.Length > 0) {
                    string depText = "Depende de: " + String.Join(", ", deps.Cast<string>());
                    text.AppendLine(depText);
                    tStack.Children.Add(new TextBlock { Text = depText, FontFamily = new FontFamily("Consolas"), FontSize = 11, Foreground = TextMuted, Margin = new Thickness(0, 6, 0, 0) });
                }
                foreach (string criterion in (object[])task["acceptance_criteria"]) {
                    text.AppendLine("  - " + criterion);
                    tStack.Children.Add(new TextBlock { Text = "–  " + criterion, FontSize = 12, Foreground = TextSecondary, Margin = new Thickness(2, 4, 0, 0) });
                }
                row.Child = tStack;
                canvasStack.Children.Add(row);
                text.AppendLine();
            }

            foreach (Dictionary<string, object> warning in (object[])validated["warnings"]) {
                string msg = Value(warning, "message");
                text.AppendLine("Aviso: " + msg);
                canvasStack.Children.Add(new TextBlock {
                    Text = "Aviso: " + msg, FontSize = 12, Foreground = AccentAmber,
                    TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 10, 0, 0)
                });
            }

            pendingPlan = json.Serialize(validated);
            planFolder = System.IO.Path.GetFullPath(folderBox.Text);
            runPlanHeaderBtn.Visibility = Visibility.Visible;

            plainOutput.Clear();
            plainOutput.Append(text.ToString());
        } catch (Exception error) {
            logTextBox.AppendText("No se pudo presentar el plan: " + error.Message + Environment.NewLine);
        }
    }

    private void RenderPlanResult()
    {
        canvasStack.Children.Clear();
        canvasScroll.ScrollToTop();
        try {
            var report = (Dictionary<string, object>)json.DeserializeObject(rawStdout.ToString());
            bool ok = Value(report, "succeeded") == "True";
            var text = new StringBuilder(ok ? "PLAN COMPLETADO\r\n\r\n" : "PLAN CON FALLOS\r\n\r\n");

            canvasStack.Children.Add(CreateDotLabel(ok ? "Plan completado" : "Plan con fallos", ok ? AccentEmerald : AccentRose, true));

            foreach (Dictionary<string, object> task in (object[])report["tasks"]) {
                string tid = Value(task, "task_id");
                string state = Value(task, "state");
                string assigned = Value(task, "assigned_agent");
                string worktree = Value(task, "worktree");
                string err = Value(task, "error");
                text.AppendLine(tid + " — " + state + (String.IsNullOrEmpty(assigned) ? "" : " — " + assigned) + (String.IsNullOrEmpty(worktree) ? "" : " [" + worktree + "]") + (String.IsNullOrEmpty(err) ? "" : " (" + err + ")"));

                SolidColorBrush color = state == "completed" ? AccentEmerald : state == "failed" ? AccentRose : TextMuted;
                var row = new Border {
                    BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 1, 0, 0),
                    Padding = new Thickness(0, 10, 0, 10), Margin = new Thickness(0, 6, 0, 0)
                };
                var s = new StackPanel();
                var line = new StackPanel { Orientation = Orientation.Horizontal };
                line.Children.Add(new TextBlock { Text = tid, FontFamily = new FontFamily("Consolas"), FontSize = 12, Foreground = TextPrimary, Margin = new Thickness(0, 0, 12, 0), VerticalAlignment = VerticalAlignment.Center });
                line.Children.Add(CreateDotLabel(state, color, false));
                if (!String.IsNullOrEmpty(assigned)) line.Children.Add(CreateDotLabel(assigned, ProviderBrush(assigned), false));
                s.Children.Add(line);
                if (!String.IsNullOrEmpty(worktree)) {
                    s.Children.Add(new TextBlock { Text = worktree, FontFamily = new FontFamily("Consolas"), FontSize = 11, Foreground = TextMuted, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 5, 0, 0) });
                }
                if (!String.IsNullOrEmpty(err)) {
                    s.Children.Add(new TextBlock { Text = err, FontSize = 12, Foreground = AccentRose, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 5, 0, 0) });
                }
                row.Child = s;
                canvasStack.Children.Add(row);
            }

            plainOutput.Clear();
            plainOutput.Append(text.ToString());
        } catch (Exception error) {
            logTextBox.AppendText("No se pudo presentar el resultado del plan: " + error.Message + Environment.NewLine);
        }
    }

    private void RenderSessions()
    {
        canvasStack.Children.Clear();
        canvasScroll.ScrollToTop();
        loadedSessions.Clear();
        try {
            var rows = (object[])json.DeserializeObject(rawStdout.ToString());
            var text = new StringBuilder("SESIONES DEL PROYECTO\r\n\r\n");
            canvasStack.Children.Add(CreateSectionHeader("SESIONES (" + rows.Length + ")", TextMuted));

            if (rows.Length == 0) {
                text.AppendLine("Todavía no hay sesiones en esta carpeta.");
                canvasStack.Children.Add(new TextBlock {
                    Text = "Todavía no hay sesiones en esta carpeta.", FontSize = 12.5,
                    Foreground = TextSecondary, Margin = new Thickness(0, 12, 0, 0)
                });
            } else {
                foreach (Dictionary<string, object> row in rows) {
                    loadedSessions.Add(row);
                    string id = Value(row, "id");
                    string activeAgent = Value(row, "active_agent");
                    object[] turnArray = row.ContainsKey("turns") && row["turns"] is object[] ? (object[])row["turns"] : new object[0];
                    int turns = turnArray.Length;
                    string firstPrompt = "";
                    if (turns > 0 && turnArray[0] is Dictionary<string, object>) {
                        firstPrompt = Value((Dictionary<string, object>)turnArray[0], "prompt").Replace("\r", " ").Replace("\n", " ").Trim();
                        if (firstPrompt.Length > 92) firstPrompt = firstPrompt.Substring(0, 92) + "…";
                    }
                    string title = String.IsNullOrEmpty(firstPrompt) ? "(sesión sin turnos)" : firstPrompt;
                    string cwd = Value(row, "working_dir");
                    text.AppendLine(id + " — " + activeAgent + " | Turnos: " + turns + " | " + title);

                    var item = new Border {
                        BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 0, 0, 1),
                        Padding = new Thickness(0, 11, 0, 11)
                    };
                    var dock = new DockPanel();
                    var capturedRow = row;
                    var resumeBtn = new Button {
                        Content = String.Equals(id, activeSessionId, StringComparison.OrdinalIgnoreCase) ? "Activa" : "Continuar",
                        Style = (Style)FindResource("ModernButton"),
                        Padding = new Thickness(10, 4, 10, 4), FontSize = 11.5,
                        VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(12, 0, 0, 0)
                    };
                    resumeBtn.Click += delegate { OpenSession(capturedRow); };
                    DockPanel.SetDock(resumeBtn, Dock.Right);
                    dock.Children.Add(resumeBtn);

                    var s = new StackPanel();
                    s.Children.Add(new TextBlock {
                        Text = title, FontSize = 13, FontWeight = FontWeights.SemiBold,
                        Foreground = turns == 0 ? TextMuted : TextPrimary,
                        TextTrimming = TextTrimming.CharacterEllipsis
                    });
                    var meta = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 4, 0, 0) };
                    meta.Children.Add(new TextBlock {
                        Text = ShortId(id), FontFamily = new FontFamily("Consolas"), FontSize = 11,
                        Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 10, 0)
                    });
                    if (!String.IsNullOrEmpty(activeAgent)) meta.Children.Add(CreateDotLabel(activeAgent, ProviderBrush(activeAgent), false));
                    meta.Children.Add(new TextBlock {
                        Text = turns + (turns == 1 ? " turno" : " turnos"),
                        FontSize = 11, Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center
                    });
                    s.Children.Add(meta);
                    dock.Children.Add(s);
                    item.Child = dock;
                    canvasStack.Children.Add(item);
                }
            }

            plainOutput.Clear();
            plainOutput.Append(text.ToString());
        } catch (Exception error) {
            logTextBox.AppendText("No se pudieron presentar las sesiones: " + error.Message + Environment.NewLine);
        }
    }

    private void RenderPlainTextResult(string operation, string content, bool success)
    {
        canvasStack.Children.Clear();
        canvasScroll.ScrollToTop();
        plainOutput.Clear();
        plainOutput.Append(content);

        canvasStack.Children.Add(CreateSectionHeader(operation.ToUpperInvariant(), success ? TextMuted : AccentRose));
        var body = CreateSelectableText(String.IsNullOrWhiteSpace(content) ? "(sin salida)" : content.TrimEnd(), operation == "validate");
        body.Margin = new Thickness(0, 10, 0, 0);
        canvasStack.Children.Add(body);
    }

    // ================= UI HELPERS =================

    private static SolidColorBrush Brush(string hex)
    {
        var b = new SolidColorBrush(ColorFrom(hex));
        b.Freeze();
        return b;
    }

    private static Color ColorFrom(string hex)
    {
        return (Color)ColorConverter.ConvertFromString(hex);
    }

    private static SolidColorBrush ProviderBrush(string agent)
    {
        string lower = (agent ?? "").ToLowerInvariant();
        if (lower.Contains("codex")) return AccentEmerald;
        if (lower.Contains("claude")) return AccentAmber;
        if (lower.Contains("gemini")) return AccentSky;
        if (lower.Contains("antigravity")) return AccentFuchsia;
        return TextSecondary;
    }

    private static TextBlock CreateSectionHeader(string text, SolidColorBrush color)
    {
        return new TextBlock {
            Text = text, FontSize = 10.5, FontWeight = FontWeights.SemiBold, Foreground = color
        };
    }

    private static StackPanel CreateDotLabel(string text, SolidColorBrush dotColor, bool emphasize)
    {
        var panel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 14, 0) };
        panel.Children.Add(new Ellipse { Width = 6, Height = 6, Fill = dotColor, Margin = new Thickness(0, 0, 6, 0), VerticalAlignment = VerticalAlignment.Center });
        panel.Children.Add(new TextBlock {
            Text = text, FontSize = emphasize ? 12.5 : 11.5,
            FontWeight = emphasize ? FontWeights.SemiBold : FontWeights.Normal,
            Foreground = emphasize ? TextPrimary : TextSecondary,
            VerticalAlignment = VerticalAlignment.Center
        });
        return panel;
    }

    private static TextBox CreateSelectableText(string text, bool monospace)
    {
        return new TextBox {
            Text = text, IsReadOnly = true, TextWrapping = TextWrapping.Wrap,
            Background = Brushes.Transparent, Foreground = TextPrimary,
            BorderThickness = new Thickness(0), Padding = new Thickness(0),
            FontFamily = new FontFamily(monospace ? "Consolas" : "Segoe UI"),
            FontSize = monospace ? 12.5 : 13
        };
    }

    private static string Value(Dictionary<string, object> item, string key)
    {
        object value;
        return item.TryGetValue(key, out value) && value != null ? value.ToString() : "";
    }

    private static readonly Geometry LogoInnerArch = ParseFrozenGeometry("M 130 356 A 126 126 0 0 1 382 356 L 346 356 A 90 90 0 0 0 166 356 Z");
    private static readonly Geometry LogoOuterLeftArch = ParseFrozenGeometry("M 56 356 A 200 200 0 0 1 237 156.90 L 237 193.10 A 164 164 0 0 0 92 356 Z");
    private static readonly Geometry LogoOuterRightArch = ParseFrozenGeometry("M 275 156.90 A 200 200 0 0 1 456 356 L 420 356 A 164 164 0 0 0 275 193.10 Z");

    private static Geometry ParseFrozenGeometry(string data)
    {
        var g = Geometry.Parse(data);
        g.Freeze();
        return g;
    }

    private static UIElement CreateLogoMark(double size)
    {
        var canvas = new Canvas { Width = 512, Height = 512 };
        canvas.Children.Add(new System.Windows.Shapes.Path { Data = LogoInnerArch, Fill = Brushes.White });
        canvas.Children.Add(new System.Windows.Shapes.Path { Data = LogoOuterLeftArch, Fill = Brushes.White });
        canvas.Children.Add(new System.Windows.Shapes.Path { Data = LogoOuterRightArch, Fill = Brushes.White });
        return new Viewbox {
            Width = size, Height = size, Stretch = Stretch.Uniform,
            HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center,
            Child = canvas
        };
    }

    private static ImageSource CreateBrandIcon()
    {
        var visual = new DrawingVisual();
        using (var dc = visual.RenderOpen()) {
            dc.PushTransform(new ScaleTransform(64.0 / 512.0, 64.0 / 512.0));
            dc.DrawRoundedRectangle(Brushes.Black, null, new Rect(0, 0, 512, 512), 96, 96);
            dc.DrawGeometry(Brushes.White, null, LogoInnerArch);
            dc.DrawGeometry(Brushes.White, null, LogoOuterLeftArch);
            dc.DrawGeometry(Brushes.White, null, LogoOuterRightArch);
            dc.Pop();
        }
        var bmp = new RenderTargetBitmap(64, 64, 96, 96, PixelFormats.Pbgra32);
        bmp.Render(visual);
        bmp.Freeze();
        return bmp;
    }

    // Native Windows 10/11 Dark Title Bar
    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);

    private void ApplyDarkTitleBar()
    {
        try {
            IntPtr hwnd = new WindowInteropHelper(this).Handle;
            if (hwnd == IntPtr.Zero) return;
            int dark = 0;
            DwmSetWindowAttribute(hwnd, 20, ref dark, sizeof(int));
            DwmSetWindowAttribute(hwnd, 19, ref dark, sizeof(int));
            int captionBgr = 0x00F7F6F6; // #F6F6F7
            DwmSetWindowAttribute(hwnd, 35, ref captionBgr, sizeof(int));
            int textBgr = 0x000B0909; // #09090B
            DwmSetWindowAttribute(hwnd, 36, ref textBgr, sizeof(int));
        } catch { }
    }

    private void PickWorkspaceFolder()
    {
        try {
            string picked = NativeFolderPicker.Pick(new WindowInteropHelper(this).Handle, folderBox.Text);
            if (!String.IsNullOrEmpty(picked)) folderBox.Text = picked;
        } catch (Exception error) {
            SetStatus("No se pudo abrir el selector de carpetas: " + error.Message, AccentAmber);
        }
    }

    internal Task StopAsync()
    {
        // shortcut: cancellation kills the CLI tree without recording the unfinished turn; use app-server cancellation when available.
        var process = running;
        if (process == null) return Task.FromResult(0);
        try {
            if (process.HasExited) return Task.FromResult(0);
            cancelled = true;
            stopBtn.IsEnabled = false;
            SetStatus("Deteniendo árbol de procesos…", AccentAmber);
            processJob.Terminate();
        } catch (InvalidOperationException) { }
        catch (Exception error) {
            cancelled = false;
            logTextBox.AppendText(error.Message + Environment.NewLine);
            SetStatus("Error al cancelar: " + error.Message, AccentRose);
            stopBtn.IsEnabled = true;
        }
        return Task.FromResult(0);
    }

    private sealed class SessionTurnView
    {
        public string Agent;
        public string Prompt;
        public string Response;
    }

    private sealed class ProviderBadge
    {
        public bool? Installed;
        public Button Action;
        public Ellipse Dot;
        public TextBlock Subtitle;
        public SolidColorBrush BrandBrush;
    }
}

// Clean modal login dialog: runs the provider's official login CLI with no console window,
// guides the user to complete authentication in the browser, and auto-closes on success.
internal sealed class ProviderLoginDialog : Window
{
    private static readonly Regex UrlRegex = new Regex(@"https?://[^\s""'<>]+", RegexOptions.Compiled | RegexOptions.IgnoreCase);
    private readonly ProcessStartInfo startInfo;
    private readonly string providerKey;
    private readonly TextBlock stateText;
    private readonly Button openBrowserBtn;
    private readonly Button detailsToggle;
    private readonly TextBox detailsBox;
    private readonly Border detailsFrame;
    private Process process;
    private ProcessJob job;
    private bool userClosed;

    internal string DetectedUrl { get; private set; }
    internal string ErrorMessage { get; private set; }

    internal ProviderLoginDialog(Window owner, string key, string displayName, ProcessStartInfo info)
    {
        Owner = owner;
        providerKey = key;
        startInfo = info;
        Title = "Iniciar sesión — " + displayName;
        Width = 460;
        SizeToContent = SizeToContent.Height;
        ResizeMode = ResizeMode.NoResize;
        WindowStartupLocation = WindowStartupLocation.CenterOwner;
        ShowInTaskbar = false;
        Background = Brushes.White;
        Foreground = new SolidColorBrush((Color)ColorConverter.ConvertFromString("#09090B"));
        FontFamily = new FontFamily("Segoe UI");
        UseLayoutRounding = true;
        SnapsToDevicePixels = true;

        var root = new StackPanel { Margin = new Thickness(24, 22, 24, 20) };
        root.Children.Add(new TextBlock {
            Text = "Iniciar sesión en " + displayName,
            FontSize = 16, FontWeight = FontWeights.SemiBold,
            Foreground = new SolidColorBrush((Color)ColorConverter.ConvertFromString("#09090B"))
        });

        string body = "Se ha lanzado el registro oficial sin abrir consola. Completa el inicio de sesión en tu navegador; esta ventana se cerrará sola al terminar.";
        root.Children.Add(new TextBlock {
            Text = body, FontSize = 12.5, TextWrapping = TextWrapping.Wrap,
            Foreground = new SolidColorBrush((Color)ColorConverter.ConvertFromString("#52525B")),
            Margin = new Thickness(0, 8, 0, 14)
        });

        stateText = new TextBlock {
            Text = "Esperando confirmación en el navegador…",
            FontSize = 12, FontWeight = FontWeights.Medium,
            Foreground = new SolidColorBrush((Color)ColorConverter.ConvertFromString("#18181B")),
            TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 0, 0, 12)
        };
        root.Children.Add(stateText);

        openBrowserBtn = new Button {
            Content = "Abrir en el navegador",
            Style = (Style)owner.FindResource("PrimaryButton"),
            HorizontalAlignment = HorizontalAlignment.Left,
            Margin = new Thickness(0, 0, 0, 12),
            Visibility = Visibility.Collapsed
        };
        openBrowserBtn.Click += delegate { OpenDetectedUrl(); };
        root.Children.Add(openBrowserBtn);

        detailsBox = new TextBox {
            IsReadOnly = true, TextWrapping = TextWrapping.Wrap, Height = 110,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Background = Brushes.Transparent, BorderThickness = new Thickness(0),
            FontFamily = new FontFamily("Consolas"), FontSize = 11,
            Foreground = new SolidColorBrush((Color)ColorConverter.ConvertFromString("#27272A"))
        };
        detailsFrame = new Border {
            Background = new SolidColorBrush((Color)ColorConverter.ConvertFromString("#FAFAFA")),
            BorderBrush = new SolidColorBrush((Color)ColorConverter.ConvertFromString("#E4E4E7")),
            BorderThickness = new Thickness(1), CornerRadius = new CornerRadius(5),
            Padding = new Thickness(8, 6, 8, 6), Margin = new Thickness(0, 0, 0, 14),
            Visibility = Visibility.Collapsed, Child = detailsBox
        };
        root.Children.Add(detailsFrame);

        var footer = new DockPanel();
        var rightButtons = new StackPanel { Orientation = Orientation.Horizontal };
        var cancelBtn = new Button {
            Content = "Cancelar", Style = (Style)owner.FindResource("ModernButton"),
            Margin = new Thickness(0, 0, 8, 0)
        };
        cancelBtn.Click += delegate {
            userClosed = true;
            TerminateProcess();
            DialogResult = false;
        };
        var doneBtn = new Button {
            Content = "Ya inicié sesión", Style = (Style)owner.FindResource("PrimaryButton")
        };
        doneBtn.Click += delegate {
            userClosed = true;
            TerminateProcess();
            DialogResult = true;
        };
        rightButtons.Children.Add(cancelBtn);
        rightButtons.Children.Add(doneBtn);
        DockPanel.SetDock(rightButtons, Dock.Right);
        footer.Children.Add(rightButtons);

        detailsToggle = new Button {
            Content = "Ver detalles", Style = (Style)owner.FindResource("GhostButton"),
            HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Center
        };
        detailsToggle.Click += delegate {
            bool open = detailsFrame.Visibility == Visibility.Visible;
            detailsFrame.Visibility = open ? Visibility.Collapsed : Visibility.Visible;
            detailsToggle.Content = open ? "Ver detalles" : "Ocultar detalles";
        };
        footer.Children.Add(detailsToggle);
        root.Children.Add(footer);
        Content = root;

        SourceInitialized += delegate { ApplyLightTitleBar(); };
        Loaded += async delegate { await RunLoginProcessAsync(); };
        Closing += delegate { userClosed = true; TerminateProcess(); };
    }

    private async Task RunLoginProcessAsync()
    {
        try {
            job = new ProcessJob();
            process = new Process { StartInfo = startInfo };
            if (!process.Start()) throw new InvalidOperationException("No se pudo iniciar el proceso de inicio de sesión.");
            try { job.Attach(process); }
            catch { process.Kill(); throw; }
            if (startInfo.RedirectStandardInput) {
                try { process.StandardInput.Close(); } catch { }
            }

            await Task.WhenAll(
                ReadStreamAsync(process.StandardOutput),
                ReadStreamAsync(process.StandardError),
                Task.Run((Action)process.WaitForExit));

            if (userClosed) return;
            if (process.ExitCode == 0) {
                stateText.Text = "Sesión iniciada correctamente.";
                DialogResult = true;
            } else {
                ErrorMessage = "el proceso terminó con código " + process.ExitCode;
                stateText.Text = "No se pudo completar el inicio de sesión automáticamente (código " + process.ExitCode + "). Revisa los detalles o inicia sesión en tu navegador.";
                detailsFrame.Visibility = Visibility.Visible;
                detailsToggle.Content = "Ocultar detalles";
            }
        } catch (Exception error) {
            if (userClosed) return;
            ErrorMessage = error.Message;
            stateText.Text = "Error: " + error.Message;
            detailsFrame.Visibility = Visibility.Visible;
            detailsToggle.Content = "Ocultar detalles";
        } finally {
            TerminateProcess();
        }
    }

    private async Task ReadStreamAsync(StreamReader reader)
    {
        string line;
        while ((line = await reader.ReadLineAsync()) != null) {
            detailsBox.AppendText(line + Environment.NewLine);
            detailsBox.ScrollToEnd();
            string url = ExtractAuthUrl(line);
            if (!String.IsNullOrEmpty(url)) {
                DetectedUrl = url;
                openBrowserBtn.Visibility = Visibility.Visible;
                stateText.Text = "Abre el enlace en tu navegador para completar el registro.";
            }
        }
    }

    internal static string ExtractAuthUrl(string line)
    {
        if (String.IsNullOrEmpty(line)) return null;
        var match = UrlRegex.Match(line);
        if (!match.Success) return null;
        string url = match.Value.TrimEnd('.', ',', ')', ']', ';');
        bool safe = url.StartsWith("https://", StringComparison.OrdinalIgnoreCase)
            || url.StartsWith("http://localhost", StringComparison.OrdinalIgnoreCase)
            || url.StartsWith("http://127.0.0.1", StringComparison.OrdinalIgnoreCase);
        return safe ? url : null;
    }

    private void OpenDetectedUrl()
    {
        if (String.IsNullOrEmpty(DetectedUrl)) return;
        try { Process.Start(new ProcessStartInfo(DetectedUrl) { UseShellExecute = true }); }
        catch (Exception error) { stateText.Text = "No se pudo abrir el navegador: " + error.Message; }
    }

    private void TerminateProcess()
    {
        try { if (job != null) { job.Terminate(); job.Dispose(); job = null; } } catch { }
        try { if (process != null) { process.Dispose(); process = null; } } catch { }
    }

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);

    private void ApplyLightTitleBar()
    {
        try {
            IntPtr hwnd = new WindowInteropHelper(this).Handle;
            if (hwnd == IntPtr.Zero) return;
            int dark = 0;
            DwmSetWindowAttribute(hwnd, 20, ref dark, sizeof(int));
            int captionBgr = 0x00FFFFFF;
            DwmSetWindowAttribute(hwnd, 35, ref captionBgr, sizeof(int));
            int textBgr = 0x000B0909;
            DwmSetWindowAttribute(hwnd, 36, ref textBgr, sizeof(int));
        } catch { }
    }
}

// Modern Windows Explorer Folder Picker via COM IFileOpenDialog (FOS_PICKFOLDERS)
internal static class NativeFolderPicker
{
    internal static string Pick(IntPtr owner, string initialPath)
    {
        var dialog = (IFileOpenDialog)new FileOpenDialog();
        try {
            uint options;
            dialog.GetOptions(out options);
            dialog.SetOptions(options | 0x00000020 | 0x00000040); // FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM
            dialog.SetTitle("Selecciona la carpeta del proyecto");
            if (!String.IsNullOrWhiteSpace(initialPath) && Directory.Exists(initialPath)) {
                IShellItem item;
                Guid iid = typeof(IShellItem).GUID;
                if (SHCreateItemFromParsingName(initialPath, IntPtr.Zero, ref iid, out item) == 0 && item != null) {
                    dialog.SetFolder(item);
                    Marshal.ReleaseComObject(item);
                }
            }
            if (dialog.Show(owner) != 0) return null;
            IShellItem result;
            dialog.GetResult(out result);
            if (result == null) return null;
            try {
                string path;
                result.GetDisplayName(0x80058000, out path); // SIGDN_FILESYSPATH
                return path;
            } finally { Marshal.ReleaseComObject(result); }
        } finally { Marshal.ReleaseComObject(dialog); }
    }

    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    private static extern int SHCreateItemFromParsingName(string path, IntPtr pbc, ref Guid riid, out IShellItem ppv);

    [ComImport, Guid("DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7")]
    private class FileOpenDialog { }

    [ComImport, Guid("42f85136-db7e-439c-85f1-e4075d135fc8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IFileOpenDialog
    {
        [PreserveSig] int Show(IntPtr parent);
        void SetFileTypes(uint count, IntPtr filterSpec);
        void SetFileTypeIndex(uint index);
        void GetFileTypeIndex(out uint index);
        void Advise(IntPtr events, out uint cookie);
        void Unadvise(uint cookie);
        void SetOptions(uint options);
        void GetOptions(out uint options);
        void SetDefaultFolder(IShellItem psi);
        void SetFolder(IShellItem psi);
        void GetFolder(out IShellItem ppsi);
        void GetCurrentSelection(out IShellItem ppsi);
        void SetFileName([MarshalAs(UnmanagedType.LPWStr)] string name);
        void GetFileName([MarshalAs(UnmanagedType.LPWStr)] out string name);
        void SetTitle([MarshalAs(UnmanagedType.LPWStr)] string title);
        void SetOkButtonLabel([MarshalAs(UnmanagedType.LPWStr)] string text);
        void SetFileNameLabel([MarshalAs(UnmanagedType.LPWStr)] string label);
        void GetResult(out IShellItem ppsi);
    }

    [ComImport, Guid("43826D1E-E718-42EE-BC55-A1E261C37BFE"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IShellItem
    {
        void BindToHandler(IntPtr pbc, ref Guid bhid, ref Guid riid, out IntPtr ppv);
        void GetParent(out IShellItem ppsi);
        void GetDisplayName(uint sigdnName, [MarshalAs(UnmanagedType.LPWStr)] out string ppszName);
    }
}

// Job membership propagates to descendants; closing the GUI also closes the last job handle.
internal sealed class ProcessJob : IDisposable
{
    private IntPtr handle;

    [StructLayout(LayoutKind.Sequential)]
    private struct BasicLimits {
        public long ProcessTime, JobTime;
        public uint Flags;
        public UIntPtr MinWorkingSet, MaxWorkingSet;
        public uint ActiveProcesses;
        public UIntPtr Affinity;
        public uint PriorityClass, SchedulingClass;
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct IoCounters { public ulong Reads, Writes, Others, ReadBytes, WriteBytes, OtherBytes; }
    [StructLayout(LayoutKind.Sequential)]
    private struct ExtendedLimits {
        public BasicLimits Basic;
        public IoCounters Io;
        public UIntPtr ProcessMemory, JobMemory, PeakProcessMemory, PeakJobMemory;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr CreateJobObject(IntPtr attributes, string name);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetInformationJobObject(IntPtr job, int type, ref ExtendedLimits limits, uint size);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool TerminateJobObject(IntPtr job, uint exitCode);
    [DllImport("kernel32.dll")]
    private static extern bool CloseHandle(IntPtr handle);

    internal ProcessJob()
    {
        handle = CreateJobObject(IntPtr.Zero, null);
        if (handle == IntPtr.Zero) throw new Win32Exception();
        var limits = new ExtendedLimits();
        limits.Basic.Flags = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if (!SetInformationJobObject(handle, 9, ref limits, (uint)Marshal.SizeOf(limits))) {
            var error = new Win32Exception();
            Dispose();
            throw error;
        }
    }

    internal void Attach(Process process)
    {
        if (!AssignProcessToJobObject(handle, process.Handle)) throw new Win32Exception();
    }

    internal void Terminate()
    {
        if (!TerminateJobObject(handle, 1)) throw new Win32Exception();
    }

    public void Dispose()
    {
        if (handle != IntPtr.Zero) { CloseHandle(handle); handle = IntPtr.Zero; }
    }
}
