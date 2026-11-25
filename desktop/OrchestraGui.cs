using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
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
            if (String.Equals(fullCurrent, fullBase, StringComparison.OrdinalIgnoreCase)) {
                var dir = new DirectoryInfo(fullBase);
                if (dir.Parent != null && dir.Parent.Parent != null
                    && String.Equals(dir.Parent.Name, "dist", StringComparison.OrdinalIgnoreCase)) {
                    return dir.Parent.Parent.FullName;
                }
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
    // Color palette (Obsidian / Linear / VS Code Dark inspired)
    private static readonly SolidColorBrush BgWindow = Brush("#0D1117");
    private static readonly SolidColorBrush BgSidebar = Brush("#11161F");
    private static readonly SolidColorBrush BgSurface = Brush("#161C27");
    private static readonly SolidColorBrush BgSurfaceElevated = Brush("#1C2433");
    private static readonly SolidColorBrush BgConsole = Brush("#0A0E14");
    private static readonly SolidColorBrush BorderSubtle = Brush("#222B3B");
    private static readonly SolidColorBrush BorderAccent = Brush("#334155");
    private static readonly SolidColorBrush TextPrimary = Brush("#F1F5F9");
    private static readonly SolidColorBrush TextSecondary = Brush("#94A3B8");
    private static readonly SolidColorBrush TextMuted = Brush("#64748B");
    private static readonly SolidColorBrush AccentIndigo = Brush("#6366F1");
    private static readonly SolidColorBrush AccentViolet = Brush("#8B5CF6");
    private static readonly SolidColorBrush AccentEmerald = Brush("#10B981");
    private static readonly SolidColorBrush AccentAmber = Brush("#F59E0B");
    private static readonly SolidColorBrush AccentSky = Brush("#38BDF8");
    private static readonly SolidColorBrush AccentRose = Brush("#EF4444");

    private const string ThemeXaml = @"
<ResourceDictionary xmlns=""http://schemas.microsoft.com/winfx/2006/xaml/presentation""
                    xmlns:x=""http://schemas.microsoft.com/winfx/2006/xaml"">
    <SolidColorBrush x:Key=""BgSurface"" Color=""#161C27""/>
    <SolidColorBrush x:Key=""BgHover"" Color=""#232D3F""/>
    <SolidColorBrush x:Key=""BgPressed"" Color=""#2B364B""/>
    <SolidColorBrush x:Key=""BorderSubtle"" Color=""#263144""/>
    <SolidColorBrush x:Key=""TextPrimary"" Color=""#F1F5F9""/>
    <SolidColorBrush x:Key=""TextSecondary"" Color=""#94A3B8""/>

    <Style x:Key=""ModernButton"" TargetType=""Button"">
        <Setter Property=""Background"" Value=""#1D2534""/>
        <Setter Property=""Foreground"" Value=""#E2E8F0""/>
        <Setter Property=""BorderBrush"" Value=""#2D384D""/>
        <Setter Property=""BorderThickness"" Value=""1""/>
        <Setter Property=""Padding"" Value=""14,7""/>
        <Setter Property=""FontFamily"" Value=""Segoe UI""/>
        <Setter Property=""FontSize"" Value=""12.5""/>
        <Setter Property=""FontWeight"" Value=""SemiBold""/>
        <Setter Property=""Cursor"" Value=""Hand""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            BorderBrush=""{TemplateBinding BorderBrush}""
                            BorderThickness=""{TemplateBinding BorderThickness}""
                            CornerRadius=""7"" Padding=""{TemplateBinding Padding}"">
                        <ContentPresenter HorizontalAlignment=""Center"" VerticalAlignment=""Center""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsMouseOver"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#263145""/>
                            <Setter TargetName=""bd"" Property=""BorderBrush"" Value=""#3D4D68""/>
                        </Trigger>
                        <Trigger Property=""IsPressed"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#19212E""/>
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
        <Setter Property=""Background"" Value=""#6366F1""/>
        <Setter Property=""Foreground"" Value=""#FFFFFF""/>
        <Setter Property=""BorderBrush"" Value=""#7578F7""/>
        <Setter Property=""Padding"" Value=""16,8""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            BorderBrush=""{TemplateBinding BorderBrush}""
                            BorderThickness=""1"" CornerRadius=""8"" Padding=""{TemplateBinding Padding}"">
                        <ContentPresenter HorizontalAlignment=""Center"" VerticalAlignment=""Center""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsMouseOver"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#7578F7""/>
                        </Trigger>
                        <Trigger Property=""IsPressed"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#4F46E5""/>
                        </Trigger>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.42""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""AgoraButton"" TargetType=""Button"" BasedOn=""{StaticResource PrimaryButton}"">
        <Setter Property=""Background"" Value=""#7C3AED""/>
        <Setter Property=""BorderBrush"" Value=""#8B5CF6""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            BorderBrush=""{TemplateBinding BorderBrush}""
                            BorderThickness=""1"" CornerRadius=""8"" Padding=""{TemplateBinding Padding}"">
                        <ContentPresenter HorizontalAlignment=""Center"" VerticalAlignment=""Center""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsMouseOver"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#8B5CF6""/>
                        </Trigger>
                        <Trigger Property=""IsPressed"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#6D28D9""/>
                        </Trigger>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.42""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""DangerButton"" TargetType=""Button"" BasedOn=""{StaticResource PrimaryButton}"">
        <Setter Property=""Background"" Value=""#DC2626""/>
        <Setter Property=""BorderBrush"" Value=""#EF4444""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            BorderBrush=""{TemplateBinding BorderBrush}""
                            BorderThickness=""1"" CornerRadius=""8"" Padding=""{TemplateBinding Padding}"">
                        <ContentPresenter HorizontalAlignment=""Center"" VerticalAlignment=""Center""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsMouseOver"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#EF4444""/>
                        </Trigger>
                        <Trigger Property=""IsPressed"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#B91C1C""/>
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
        <Setter Property=""Foreground"" Value=""#94A3B8""/>
        <Setter Property=""BorderThickness"" Value=""0""/>
        <Setter Property=""Padding"" Value=""12,9""/>
        <Setter Property=""HorizontalContentAlignment"" Value=""Left""/>
        <Setter Property=""FontFamily"" Value=""Segoe UI""/>
        <Setter Property=""FontSize"" Value=""13""/>
        <Setter Property=""FontWeight"" Value=""Medium""/>
        <Setter Property=""Cursor"" Value=""Hand""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            CornerRadius=""8"" Padding=""{TemplateBinding Padding}"" Margin=""0,1"">
                        <ContentPresenter HorizontalAlignment=""{TemplateBinding HorizontalContentAlignment}"" VerticalAlignment=""Center""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsMouseOver"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""Background"" Value=""#192130""/>
                            <Setter Property=""Foreground"" Value=""#F1F5F9""/>
                        </Trigger>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.5""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""NavButtonActive"" TargetType=""Button"" BasedOn=""{StaticResource NavButton}"">
        <Setter Property=""Background"" Value=""#1E273B""/>
        <Setter Property=""Foreground"" Value=""#FFFFFF""/>
        <Setter Property=""FontWeight"" Value=""SemiBold""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""Button"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            BorderBrush=""#313E59"" BorderThickness=""1""
                            CornerRadius=""8"" Padding=""{TemplateBinding Padding}"" Margin=""0,1"">
                        <Grid>
                            <Border Width=""3"" Height=""16"" Background=""#6366F1"" CornerRadius=""2""
                                    HorizontalAlignment=""Left"" Margin=""-8,0,0,0""/>
                            <ContentPresenter HorizontalAlignment=""{TemplateBinding HorizontalContentAlignment}"" VerticalAlignment=""Center""/>
                        </Grid>
                    </Border>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""DarkTextBox"" TargetType=""TextBox"">
        <Setter Property=""Background"" Value=""#121721""/>
        <Setter Property=""Foreground"" Value=""#F1F5F9""/>
        <Setter Property=""CaretBrush"" Value=""#818CF8""/>
        <Setter Property=""SelectionBrush"" Value=""#4F46E5""/>
        <Setter Property=""BorderBrush"" Value=""#252F42""/>
        <Setter Property=""BorderThickness"" Value=""1""/>
        <Setter Property=""Padding"" Value=""10,7""/>
        <Setter Property=""FontFamily"" Value=""Segoe UI""/>
        <Setter Property=""FontSize"" Value=""13""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""TextBox"">
                    <Border x:Name=""bd"" Background=""{TemplateBinding Background}""
                            BorderBrush=""{TemplateBinding BorderBrush}""
                            BorderThickness=""{TemplateBinding BorderThickness}""
                            CornerRadius=""8"">
                        <ScrollViewer x:Name=""PART_ContentHost"" Margin=""2""/>
                    </Border>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsKeyboardFocused"" Value=""True"">
                            <Setter TargetName=""bd"" Property=""BorderBrush"" Value=""#6366F1""/>
                        </Trigger>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.55""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
    </Style>

    <Style x:Key=""DarkComboBox"" TargetType=""ComboBox"">
        <Setter Property=""Foreground"" Value=""#E2E8F0""/>
        <Setter Property=""Background"" Value=""#18202E""/>
        <Setter Property=""BorderBrush"" Value=""#2B364B""/>
        <Setter Property=""BorderThickness"" Value=""1""/>
        <Setter Property=""FontFamily"" Value=""Segoe UI""/>
        <Setter Property=""FontSize"" Value=""12.5""/>
        <Setter Property=""Padding"" Value=""10,5""/>
        <Setter Property=""Cursor"" Value=""Hand""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""ComboBox"">
                    <Grid>
                        <ToggleButton x:Name=""Toggle"" Focusable=""False"" ClickMode=""Press""
                                      IsChecked=""{Binding Path=IsDropDownOpen, Mode=TwoWay, RelativeSource={RelativeSource TemplatedParent}}"">
                            <ToggleButton.Template>
                                <ControlTemplate TargetType=""ToggleButton"">
                                    <Border x:Name=""bd"" Background=""#18202E"" BorderBrush=""#2B364B""
                                            BorderThickness=""1"" CornerRadius=""7"" Padding=""10,5"">
                                        <Grid>
                                            <Grid.ColumnDefinitions>
                                                <ColumnDefinition Width=""*""/>
                                                <ColumnDefinition Width=""18""/>
                                            </Grid.ColumnDefinitions>
                                            <Path Grid.Column=""1"" HorizontalAlignment=""Right"" VerticalAlignment=""Center""
                                                  Fill=""#94A3B8"" Data=""M 0 0 L 4 4 L 8 0 Z""/>
                                        </Grid>
                                    </Border>
                                    <ControlTemplate.Triggers>
                                        <Trigger Property=""IsMouseOver"" Value=""True"">
                                            <Setter TargetName=""bd"" Property=""BorderBrush"" Value=""#475569""/>
                                            <Setter TargetName=""bd"" Property=""Background"" Value=""#1F293B""/>
                                        </Trigger>
                                    </ControlTemplate.Triggers>
                                </ControlTemplate>
                            </ToggleButton.Template>
                        </ToggleButton>
                        <ContentPresenter IsHitTestVisible=""False""
                                          Content=""{TemplateBinding SelectionBoxItem}""
                                          ContentTemplate=""{TemplateBinding SelectionBoxItemTemplate}""
                                          Margin=""10,5,26,5"" VerticalAlignment=""Center"" HorizontalAlignment=""Left""/>
                        <Popup x:Name=""Popup"" Placement=""Bottom"" IsOpen=""{TemplateBinding IsDropDownOpen}""
                               AllowsTransparency=""True"" Focusable=""False"" PopupAnimation=""Fade"">
                            <Border Background=""#161C27"" BorderBrush=""#334155"" BorderThickness=""1""
                                    CornerRadius=""8"" Margin=""0,4,0,0"" Padding=""4""
                                    MinWidth=""{TemplateBinding ActualWidth}"">
                                <ScrollViewer SnapsToDevicePixels=""True"">
                                    <StackPanel IsItemsHost=""True""/>
                                </ScrollViewer>
                            </Border>
                        </Popup>
                    </Grid>
                    <ControlTemplate.Triggers>
                        <Trigger Property=""IsEnabled"" Value=""False"">
                            <Setter Property=""Opacity"" Value=""0.45""/>
                        </Trigger>
                    </ControlTemplate.Triggers>
                </ControlTemplate>
            </Setter.Value>
        </Setter>
        <Setter Property=""ItemContainerStyle"">
            <Setter.Value>
                <Style TargetType=""ComboBoxItem"">
                    <Setter Property=""Foreground"" Value=""#E2E8F0""/>
                    <Setter Property=""Padding"" Value=""10,6""/>
                    <Setter Property=""Cursor"" Value=""Hand""/>
                    <Setter Property=""Template"">
                        <Setter.Value>
                            <ControlTemplate TargetType=""ComboBoxItem"">
                                <Border x:Name=""bd"" Background=""Transparent"" CornerRadius=""5"" Padding=""{TemplateBinding Padding}"">
                                    <ContentPresenter/>
                                </Border>
                                <ControlTemplate.Triggers>
                                    <Trigger Property=""IsHighlighted"" Value=""True"">
                                        <Setter TargetName=""bd"" Property=""Background"" Value=""#253045""/>
                                    </Trigger>
                                    <Trigger Property=""IsSelected"" Value=""True"">
                                        <Setter TargetName=""bd"" Property=""Background"" Value=""#2C3754""/>
                                        <Setter Property=""Foreground"" Value=""#FFFFFF""/>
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
        <Setter Property=""Width"" Value=""8""/>
        <Setter Property=""MinWidth"" Value=""8""/>
        <Setter Property=""Background"" Value=""Transparent""/>
        <Setter Property=""Template"">
            <Setter.Value>
                <ControlTemplate TargetType=""ScrollBar"">
                    <Track x:Name=""PART_Track"" IsDirectionReversed=""True"">
                        <Track.Thumb>
                            <Thumb>
                                <Thumb.Template>
                                    <ControlTemplate TargetType=""Thumb"">
                                        <Border x:Name=""thumb"" Background=""#2A3548"" CornerRadius=""4"" Margin=""1""/>
                                        <ControlTemplate.Triggers>
                                            <Trigger Property=""IsMouseOver"" Value=""True"">
                                                <Setter TargetName=""thumb"" Property=""Background"" Value=""#475569""/>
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
    private readonly StringBuilder rawStdout = new StringBuilder();
    private readonly StringBuilder plainOutput = new StringBuilder();

    internal Task CurrentOperation = Task.FromResult(0);
    internal string OutputText { get { return plainOutput.ToString(); } }
    internal string LogText { get { return logTextBox != null ? logTextBox.Text : ""; } }
    internal string StatusText { get { return statusText != null ? statusText.Text : ""; } }
    internal string FolderPath { get { return folderBox.Text; } set { folderBox.Text = value; } }
    internal string PromptText { get { return promptBox.Text; } set { promptBox.Text = value; } }
    internal int AgentIndex { get { return agentCombo.SelectedIndex; } set { agentCombo.SelectedIndex = value; } }
    internal int PolicyIndex { get { return policyCombo.SelectedIndex; } set { policyCombo.SelectedIndex = value; } }
    internal int RoundsIndex { get { return roundsCombo.SelectedIndex; } set { roundsCombo.SelectedIndex = value; } }
    internal int PerAgentIndex { get { return perAgentCombo.SelectedIndex; } set { perAgentCombo.SelectedIndex = value; } }
    internal PlanMapView PlanMap { get { return planMap; } }
    internal bool PrimaryActionEnabled { get { return primaryCta.IsEnabled; } }
    internal bool StopActionEnabled { get { return stopBtn.IsEnabled; } }

    internal OrchestraWindow(string cliExecutable, string initialFolder, bool autoDetect, Func<string, ProcessStartInfo> installerFactory = null)
    {
        executable = cliExecutable;
        installerStartInfo = installerFactory ?? OfficialInstallerStartInfo;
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
            }
        };
    }

    private void BuildLayout(string initialFolder)
    {
        var rootGrid = new Grid();
        rootGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(272) });
        rootGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        // ================= LEFT SIDEBAR =================
        var sidebarBorder = new Border {
            Background = BgSidebar,
            BorderBrush = BorderSubtle,
            BorderThickness = new Thickness(0, 0, 1, 0),
            Padding = new Thickness(16, 18, 16, 14)
        };
        var sidebarGrid = new Grid();
        sidebarGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto }); // Brand
        sidebarGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto }); // Workspace
        sidebarGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) }); // Nav
        sidebarGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto }); // Providers

        // Brand Header
        var brandRow = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(2, 0, 0, 18) };
        var emblem = new Border {
            Width = 36, Height = 36, CornerRadius = new CornerRadius(9),
            Background = Brushes.Black, BorderBrush = Brush("#263144"), BorderThickness = new Thickness(1),
            Margin = new Thickness(0, 0, 11, 0), Padding = new Thickness(4),
            Child = CreateLogoMark(26)
        };
        var brandText = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        brandText.Children.Add(new TextBlock { Text = "Orchestra", FontSize = 17, FontWeight = FontWeights.Bold, Foreground = TextPrimary });
        brandText.Children.Add(new TextBlock { Text = "MULTI-AGENT WORKSPACE", FontSize = 9.5, FontWeight = FontWeights.SemiBold, Foreground = TextMuted });
        brandRow.Children.Add(emblem);
        brandRow.Children.Add(brandText);
        Grid.SetRow(brandRow, 0);
        sidebarGrid.Children.Add(brandRow);

        // Workspace selector card
        var wsCard = new Border {
            Background = BgSurface, BorderBrush = BorderSubtle, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(9), Padding = new Thickness(10, 9, 10, 10), Margin = new Thickness(0, 0, 0, 16)
        };
        var wsStack = new StackPanel();
        var wsHeader = new DockPanel { Margin = new Thickness(0, 0, 0, 6) };
        var browseBtn = new Button {
            Content = "Cambiar", Style = (Style)FindResource("ModernButton"),
            Padding = new Thickness(9, 3, 9, 3), FontSize = 11
        };
        browseBtn.Click += delegate { PickWorkspaceFolder(); };
        DockPanel.SetDock(browseBtn, Dock.Right);
        wsHeader.Children.Add(browseBtn);
        wsHeader.Children.Add(new TextBlock {
            Text = "PROYECTO", FontSize = 10, FontWeight = FontWeights.Bold,
            Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center
        });
        wsStack.Children.Add(wsHeader);

        folderBox = new TextBox {
            Text = initialFolder, Style = (Style)FindResource("DarkTextBox"),
            FontSize = 11.5, Padding = new Thickness(7, 5, 7, 5),
            ToolTip = "Carpeta raíz del proyecto donde operan los agentes"
        };
        folderBox.TextChanged += delegate {
            pendingPlan = null;
            if (runPlanHeaderBtn != null) runPlanHeaderBtn.Visibility = Visibility.Collapsed;
            if (footerPathText != null) footerPathText.Text = folderBox.Text;
        };
        wsStack.Children.Add(folderBox);
        wsCard.Child = wsStack;
        Grid.SetRow(wsCard, 1);
        sidebarGrid.Children.Add(wsCard);
        editingControls.Add(browseBtn);
        editingControls.Add(folderBox);

        // Navigation modes
        var navContainer = new StackPanel();
        navContainer.Children.Add(new TextBlock {
            Text = "MODOS DE TRABAJO", FontSize = 10, FontWeight = FontWeights.Bold,
            Foreground = TextMuted, Margin = new Thickness(6, 0, 0, 6)
        });
        AddNavButton(navContainer, WorkspaceMode.Run, "▶", "Ejecutar tarea", AccentIndigo);
        AddNavButton(navContainer, WorkspaceMode.Agora, "◈", "Ágora multiagente", AccentViolet);
        AddNavButton(navContainer, WorkspaceMode.Plan, "◫", "Planificador DAG", AccentSky);
        AddNavButton(navContainer, WorkspaceMode.Parallel, "⧉", "Conversaciones en paralelo", AccentViolet);

        navContainer.Children.Add(new TextBlock {
            Text = "INSPECCIÓN", FontSize = 10, FontWeight = FontWeights.Bold,
            Foreground = TextMuted, Margin = new Thickness(6, 14, 0, 6)
        });
        AddNavButton(navContainer, WorkspaceMode.Sessions, "◷", "Sesiones", TextSecondary);
        AddNavButton(navContainer, WorkspaceMode.Memory, "❖", "Memoria local", TextSecondary);
        AddNavButton(navContainer, WorkspaceMode.Validate, "✓", "Validar Rust", AccentEmerald);
        Grid.SetRow(navContainer, 2);
        sidebarGrid.Children.Add(navContainer);

        // Providers status panel at bottom of sidebar
        var provContainer = new Border {
            Background = BgSurface, BorderBrush = BorderSubtle, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(10), Padding = new Thickness(11, 10, 11, 10), Margin = new Thickness(0, 10, 0, 0)
        };
        var provStack = new StackPanel();
        var provHeader = new DockPanel { Margin = new Thickness(0, 0, 0, 8) };
        detectBtn = new Button {
            Content = "↻ Detectar", Style = (Style)FindResource("ModernButton"),
            Padding = new Thickness(8, 3, 8, 3), FontSize = 11
        };
        detectBtn.Click += delegate { TriggerDetect(); };
        DockPanel.SetDock(detectBtn, Dock.Right);
        provHeader.Children.Add(detectBtn);
        provHeader.Children.Add(new TextBlock {
            Text = "PROVEEDORES CLI", FontSize = 10, FontWeight = FontWeights.Bold,
            Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center
        });
        provStack.Children.Add(provHeader);
        editingControls.Add(detectBtn);

        AddProviderCard(provStack, "codex", "Codex CLI", AccentEmerald);
        AddProviderCard(provStack, "claude", "Claude Code", AccentAmber);
        AddProviderCard(provStack, "gemini", "Gemini CLI", AccentSky);

        provContainer.Child = provStack;
        Grid.SetRow(provContainer, 3);
        sidebarGrid.Children.Add(provContainer);

        sidebarBorder.Child = sidebarGrid;
        Grid.SetColumn(sidebarBorder, 0);
        rootGrid.Children.Add(sidebarBorder);

        // ================= MAIN WORKSPACE AREA =================
        var mainGrid = new Grid();
        mainGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto }); // Top Header
        mainGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) }); // Canvas
        mainGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto }); // Composer
        mainGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(30) }); // Status bar

        // Top Header Bar
        var topHeader = new Border {
            Background = BgWindow, BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 0, 0, 1),
            Padding = new Thickness(24, 15, 24, 14)
        };
        var headerDock = new DockPanel();

        // Right-aligned controls
        var controlsRow = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };

        var agentPanel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 12, 0) };
        agentLabel = new TextBlock { Text = "Proveedor", FontSize = 12, Foreground = TextSecondary, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 7, 0) };
        agentCombo = new ComboBox { Width = 126, Style = (Style)FindResource("DarkComboBox") };
        foreach (string item in new[] { "Automático", "Codex", "Claude", "Gemini" }) agentCombo.Items.Add(item);
        agentCombo.SelectedIndex = 0;
        agentPanel.Children.Add(agentLabel);
        agentPanel.Children.Add(agentCombo);
        controlsRow.Children.Add(agentPanel);
        agentPanelHost = agentPanel;
        editingControls.Add(agentCombo);

        policyPanel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 12, 0) };
        policyPanel.Children.Add(new TextBlock { Text = "Permisos", FontSize = 12, Foreground = TextSecondary, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 7, 0) });
        policyCombo = new ComboBox { Width = 145, Style = (Style)FindResource("DarkComboBox") };
        policyCombo.Items.Add("Solo lectura");
        policyCombo.Items.Add("Permitir cambios");
        policyCombo.SelectedIndex = 0;
        policyPanel.Children.Add(policyCombo);
        controlsRow.Children.Add(policyPanel);
        editingControls.Add(policyCombo);

        roundsPanel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 12, 0), Visibility = Visibility.Collapsed };
        roundsPanel.Children.Add(new TextBlock { Text = "Rondas", FontSize = 12, Foreground = TextSecondary, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 7, 0) });
        roundsCombo = new ComboBox { Width = 96, Style = (Style)FindResource("DarkComboBox") };
        roundsCombo.Items.Add("1 ronda");
        roundsCombo.Items.Add("2 rondas");
        roundsCombo.Items.Add("3 rondas");
        roundsCombo.SelectedIndex = 1;
        roundsPanel.Children.Add(roundsCombo);
        controlsRow.Children.Add(roundsPanel);
        editingControls.Add(roundsCombo);

        perAgentPanel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 12, 0), Visibility = Visibility.Collapsed };
        perAgentPanel.Children.Add(new TextBlock { Text = "Máx. por proveedor", FontSize = 12, Foreground = TextSecondary, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 7, 0) });
        perAgentCombo = new ComboBox { Width = 64, Style = (Style)FindResource("DarkComboBox"), ToolTip = "Conversaciones simultáneas como máximo en cada proveedor. El router elige el mejor agente entre los que tienen hueco." };
        perAgentCombo.Items.Add("1");
        perAgentCombo.Items.Add("2");
        perAgentCombo.Items.Add("3");
        perAgentCombo.SelectedIndex = 1;
        perAgentPanel.Children.Add(perAgentCombo);
        controlsRow.Children.Add(perAgentPanel);
        editingControls.Add(perAgentCombo);

        runPlanHeaderBtn = new Button {
            Content = "▶ Ejecutar plan", Style = (Style)FindResource("PrimaryButton"),
            Padding = new Thickness(13, 6, 13, 6), FontSize = 12, Margin = new Thickness(0, 0, 8, 0),
            Visibility = Visibility.Collapsed
        };
        runPlanHeaderBtn.Click += delegate { TriggerRunPlan(); };
        controlsRow.Children.Add(runPlanHeaderBtn);
        editingControls.Add(runPlanHeaderBtn);

        DockPanel.SetDock(controlsRow, Dock.Right);
        headerDock.Children.Add(controlsRow);

        var titleStack = new StackPanel { VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 18, 0) };
        headerTitle = new TextBlock { Text = "Ejecutar tarea", FontSize = 18, FontWeight = FontWeights.Bold, Foreground = TextPrimary, TextTrimming = TextTrimming.CharacterEllipsis };
        headerSubtitle = new TextBlock { Text = "Lanza una instrucción con streaming normalizado.", FontSize = 12, Foreground = TextSecondary, Margin = new Thickness(0, 2, 0, 0), TextTrimming = TextTrimming.CharacterEllipsis };
        titleStack.Children.Add(headerTitle);
        titleStack.Children.Add(headerSubtitle);
        headerDock.Children.Add(titleStack);

        topHeader.Child = headerDock;
        Grid.SetRow(topHeader, 0);
        mainGrid.Children.Add(topHeader);

        // Canvas + Sub-toolbar (Vista / Registro / Copiar)
        var bodyGrid = new Grid { Margin = new Thickness(24, 14, 24, 10) };
        bodyGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        bodyGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        var tabBar = new DockPanel { Margin = new Thickness(0, 0, 0, 10) };
        copyBtn = new Button {
            Content = "Copiar salida", Style = (Style)FindResource("ModernButton"),
            Padding = new Thickness(11, 4, 11, 4), FontSize = 11.5
        };
        copyBtn.Click += delegate {
            string text = showingLogs ? logTextBox.Text : plainOutput.ToString();
            if (!String.IsNullOrEmpty(text)) {
                try { Clipboard.SetText(text); SetStatus("Contenido copiado al portapapeles.", AccentEmerald); }
                catch { }
            }
        };
        DockPanel.SetDock(copyBtn, Dock.Right);
        tabBar.Children.Add(copyBtn);

        var tabPills = new Border {
            Background = BgSurface, BorderBrush = BorderSubtle, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(8), Padding = new Thickness(3), HorizontalAlignment = HorizontalAlignment.Left
        };
        var tabPillStack = new StackPanel { Orientation = Orientation.Horizontal };
        viewTabBtn = CreateSubTabButton("Vista", true);
        logTabBtn = CreateSubTabButton("Registro", false);
        viewTabBtn.Click += delegate { SetOutputTab(false); };
        logTabBtn.Click += delegate { SetOutputTab(true); };
        tabPillStack.Children.Add(viewTabBtn);
        tabPillStack.Children.Add(logTabBtn);
        tabPills.Child = tabPillStack;
        tabBar.Children.Add(tabPills);

        Grid.SetRow(tabBar, 0);
        bodyGrid.Children.Add(tabBar);

        // Output views container
        var contentHost = new Border {
            Background = BgSurface, BorderBrush = BorderSubtle, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(12), ClipToBounds = true
        };
        var viewsGrid = new Grid();

        canvasStack = new StackPanel { Margin = new Thickness(18, 16, 18, 18) };
        canvasScroll = new ScrollViewer {
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            Content = canvasStack
        };

        logTextBox = new TextBox {
            IsReadOnly = true, AcceptsReturn = true, TextWrapping = TextWrapping.Wrap,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Background = BgConsole, Foreground = Brush("#CBD5E1"),
            BorderThickness = new Thickness(0), Padding = new Thickness(16, 14, 16, 14),
            FontFamily = new FontFamily("Consolas"), FontSize = 12,
            Visibility = Visibility.Collapsed
        };

        viewsGrid.Children.Add(canvasScroll);
        viewsGrid.Children.Add(logTextBox);
        contentHost.Child = viewsGrid;
        Grid.SetRow(contentHost, 1);
        bodyGrid.Children.Add(contentHost);

        Grid.SetRow(bodyGrid, 1);
        mainGrid.Children.Add(bodyGrid);

        // Bottom Composer Dock
        composerCard = new Border {
            Background = BgSurface, BorderBrush = BorderAccent, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(12), Margin = new Thickness(24, 2, 24, 14),
            Padding = new Thickness(14, 12, 14, 10)
        };
        var composerStack = new StackPanel();
        promptBox = new TextBox {
            Text = "Describe la estructura del proyecto sin modificar archivos.",
            AcceptsReturn = true, TextWrapping = TextWrapping.Wrap,
            MinHeight = 62, MaxHeight = 140,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Background = Brushes.Transparent, Foreground = TextPrimary, CaretBrush = AccentIndigo,
            SelectionBrush = AccentIndigo, BorderThickness = new Thickness(0),
            FontFamily = new FontFamily("Segoe UI"), FontSize = 13.5
        };
        promptBox.KeyDown += delegate(object sender, KeyEventArgs e) {
            if (e.Key == Key.Enter && (Keyboard.Modifiers & ModifierKeys.Control) == ModifierKeys.Control) {
                e.Handled = true;
                TriggerPrimaryAction();
            }
        };
        composerStack.Children.Add(promptBox);
        editingControls.Add(promptBox);

        var composerFooter = new DockPanel { Margin = new Thickness(0, 10, 0, 0) };
        var actionButtons = new StackPanel { Orientation = Orientation.Horizontal };

        stopBtn = new Button {
            Content = "■ Detener", Style = (Style)FindResource("DangerButton"),
            Padding = new Thickness(14, 7, 14, 7), Margin = new Thickness(0, 0, 8, 0),
            IsEnabled = false, Visibility = Visibility.Collapsed
        };
        stopBtn.Click += async delegate { await StopAsync(); };

        primaryCta = new Button {
            Content = "▶ Ejecutar tarea", Style = (Style)FindResource("PrimaryButton"),
            Padding = new Thickness(18, 8, 18, 8)
        };
        primaryCta.Click += delegate { TriggerPrimaryAction(); };

        actionButtons.Children.Add(stopBtn);
        actionButtons.Children.Add(primaryCta);
        DockPanel.SetDock(actionButtons, Dock.Right);
        composerFooter.Children.Add(actionButtons);
        editingControls.Add(primaryCta);

        var hintText = new TextBlock {
            Text = "Ctrl + Enter para enviar  ·  Sin API keys (usa tus CLI oficiales)",
            FontSize = 11.5, Foreground = TextMuted, VerticalAlignment = VerticalAlignment.Center
        };
        composerFooter.Children.Add(hintText);

        composerStack.Children.Add(composerFooter);
        composerCard.Child = composerStack;
        Grid.SetRow(composerCard, 2);
        mainGrid.Children.Add(composerCard);

        // Slim IDE Status Bar
        var statusBar = new Border {
            Background = BgSidebar, BorderBrush = BorderSubtle, BorderThickness = new Thickness(0, 1, 0, 0),
            Padding = new Thickness(20, 0, 20, 0)
        };
        var statusDock = new DockPanel();
        footerPathText = new TextBlock {
            Text = initialFolder, FontSize = 11, Foreground = TextMuted,
            VerticalAlignment = VerticalAlignment.Center, TextTrimming = TextTrimming.CharacterEllipsis,
            MaxWidth = 420
        };
        DockPanel.SetDock(footerPathText, Dock.Right);
        statusDock.Children.Add(footerPathText);

        var statusLeft = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        statusDot = new Ellipse { Width = 8, Height = 8, Fill = AccentEmerald, Margin = new Thickness(0, 0, 8, 0) };
        statusText = new TextBlock { Text = "Listo. Selecciona un proyecto o ejecuta Detectar agentes.", FontSize = 11.5, Foreground = TextSecondary };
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

    private void AddNavButton(StackPanel parent, WorkspaceMode mode, string icon, string label, SolidColorBrush iconBrush)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal };
        row.Children.Add(new TextBlock { Text = icon, Width = 22, Foreground = iconBrush, FontSize = 13, VerticalAlignment = VerticalAlignment.Center });
        row.Children.Add(new TextBlock { Text = label, VerticalAlignment = VerticalAlignment.Center });
        var btn = new Button { Content = row, Style = (Style)FindResource("NavButton") };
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
        var border = new Border {
            Background = BgWindow, BorderBrush = BorderSubtle, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(7), Padding = new Thickness(9, 7, 8, 7), Margin = new Thickness(0, 0, 0, 6)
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
        var dot = new Ellipse { Width = 8, Height = 8, Fill = TextMuted, Margin = new Thickness(0, 0, 8, 0), VerticalAlignment = VerticalAlignment.Center };
        var info = new StackPanel();
        info.Children.Add(new TextBlock { Text = label, FontSize = 12, FontWeight = FontWeights.SemiBold, Foreground = TextPrimary });
        var sub = new TextBlock { Text = "Sin comprobar", FontSize = 10.5, Foreground = TextMuted };
        info.Children.Add(sub);
        left.Children.Add(dot);
        left.Children.Add(info);
        dock.Children.Add(left);
        border.Child = dock;

        providerBadges[key] = new ProviderBadge { Dot = dot, Subtitle = sub, BrandBrush = brandColor, Action = loginBtn };
        parent.Children.Add(border);
    }

    private Button CreateSubTabButton(string text, bool active)
    {
        var btn = new Button {
            Content = text, Padding = new Thickness(12, 4, 12, 4), FontSize = 12, Cursor = Cursors.Hand,
            BorderThickness = new Thickness(0), Foreground = active ? TextPrimary : TextSecondary,
            Background = active ? BgSurfaceElevated : Brushes.Transparent,
            FontWeight = active ? FontWeights.SemiBold : FontWeights.Normal
        };
        btn.Template = CreatePillTemplate();
        return btn;
    }

    private static ControlTemplate CreatePillTemplate()
    {
        return (ControlTemplate)XamlReader.Parse(@"
<ControlTemplate xmlns=""http://schemas.microsoft.com/winfx/2006/xaml/presentation"" TargetType=""Button"">
    <Border Background=""{TemplateBinding Background}"" CornerRadius=""6"" Padding=""{TemplateBinding Padding}"">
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

        switch (mode) {
            case WorkspaceMode.Run:
                headerTitle.Text = "Ejecutar tarea";
                headerSubtitle.Text = "Envía una tarea al mejor agente disponible con streaming normalizado.";
                primaryCta.Content = "▶ Ejecutar tarea";
                primaryCta.Style = (Style)FindResource("PrimaryButton");
                break;
            case WorkspaceMode.Agora:
                headerTitle.Text = "Ágora multiagente";
                headerSubtitle.Text = "Debate por rondas entre todos los proveedores disponibles (solo lectura) con síntesis final.";
                primaryCta.Content = "◈ Iniciar debate Ágora";
                primaryCta.Style = (Style)FindResource("AgoraButton");
                break;
            case WorkspaceMode.Plan:
                headerTitle.Text = "Planificador DAG";
                headerSubtitle.Text = "Descompone una petición en tareas validadas con dependencias antes de ejecutarlas.";
                primaryCta.Content = "◫ Generar plan";
                primaryCta.Style = (Style)FindResource("PrimaryButton");
                break;
            case WorkspaceMode.Parallel:
                headerTitle.Text = "Conversaciones en paralelo";
                headerSubtitle.Text = "Una conversación por línea. Orchestra elige el mejor agente para cada una y las muestra en un mapa en vivo.";
                primaryCta.Content = "⧉ Lanzar en paralelo";
                primaryCta.Style = (Style)FindResource("AgoraButton");
                break;
            case WorkspaceMode.Sessions:
                headerTitle.Text = "Sesiones del proyecto";
                headerSubtitle.Text = "Historial persistido y enlaces de sesión por proveedor en la carpeta actual.";
                break;
            case WorkspaceMode.Memory:
                headerTitle.Text = "Memoria local";
                headerSubtitle.Text = "Resumen consolidado (memory_summary.md) que Orchestra inyecta en nuevas sesiones.";
                break;
            case WorkspaceMode.Validate:
                headerTitle.Text = "Validación determinista Rust";
                headerSubtitle.Text = "Ejecuta cargo check, cargo test y cargo clippy sobre el workspace seleccionado.";
                break;
        }
    }

    private void SetOutputTab(bool logs)
    {
        showingLogs = logs;
        canvasScroll.Visibility = logs ? Visibility.Collapsed : Visibility.Visible;
        logTextBox.Visibility = logs ? Visibility.Visible : Visibility.Collapsed;
        viewTabBtn.Background = logs ? Brushes.Transparent : BgSurfaceElevated;
        viewTabBtn.Foreground = logs ? TextSecondary : TextPrimary;
        viewTabBtn.FontWeight = logs ? FontWeights.Normal : FontWeights.SemiBold;
        logTabBtn.Background = logs ? BgSurfaceElevated : Brushes.Transparent;
        logTabBtn.Foreground = logs ? TextPrimary : TextSecondary;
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

    internal void TriggerInstall(string key)
    {
        if (!CurrentOperation.IsCompleted) return;
        CurrentOperation = InstallProviderAsync(key);
    }

    internal static ProcessStartInfo OfficialInstallerStartInfo(string key)
    {
        if (key != "codex" && key != "claude" && key != "gemini") throw new ArgumentException("Proveedor desconocido.");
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

    private List<string> TaskArguments(bool planning)
    {
        if (String.IsNullOrWhiteSpace(promptBox.Text)) throw new InvalidOperationException("Escribe una instrucción primero.");
        var args = new List<string> { planning ? "plan" : "run" };
        if (agentCombo.SelectedIndex > 0) { args.Add("--agent"); args.Add(agentCombo.SelectedItem.ToString().ToLowerInvariant()); }
        if (!planning) {
            args.Add("--json-events");
            args.Add("--timeout"); args.Add("300");
            args.Add("--sandbox"); args.Add(policyCombo.SelectedIndex == 0 ? "read-only" : "workspace-write");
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

    private void LaunchOfficialLogin(string providerKey)
    {
        // Only fixed official commands enter the interactive shell; prompts and paths never do.
        string command = providerKey == "codex" ? "codex login" : providerKey == "claude" ? "claude auth login" : "gemini";
        try {
            RefreshProcessPath();
            string wd = Directory.Exists(folderBox.Text) ? folderBox.Text : Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            Process.Start(new ProcessStartInfo("cmd.exe", "/K " + command) { UseShellExecute = true, WorkingDirectory = wd });
            SetStatus("Completa el inicio de sesión oficial de " + providerKey + " en la terminal y pulsa Detectar.", AccentSky);
        } catch (Exception error) {
            SetStatus("No se pudo abrir la terminal de login: " + error.Message, AccentRose);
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
            args.AddRange(arguments);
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

    // ================= RICH CARD RENDERERS =================

    private void ShowWelcomeCard()
    {
        canvasStack.Children.Clear();
        var hero = CreateCard(BgSurfaceElevated, BorderSubtle, new Thickness(20, 18, 20, 18));
        var stack = new StackPanel();
        stack.Children.Add(new TextBlock {
            Text = "Bienvenido a Orchestra", FontSize = 18, FontWeight = FontWeights.Bold, Foreground = TextPrimary
        });
        stack.Children.Add(new TextBlock {
            Text = "Coordina tus CLI oficiales (Codex, Claude Code y Gemini) sin API keys ni interceptar credenciales OAuth.",
            FontSize = 13, Foreground = TextSecondary, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 6, 0, 14)
        });
        var tips = new WrapPanel();
        tips.Children.Add(CreateTipChip("▶ Ejecutar", "Streaming normalizado y enrutamiento automático", AccentIndigo));
        tips.Children.Add(CreateTipChip("◈ Ágora", "Todos los agentes debaten tu propuesta por rondas", AccentViolet));
        tips.Children.Add(CreateTipChip("◫ Planificar", "Descomposición DAG validada en solo lectura", AccentSky));
        tips.Children.Add(CreateTipChip("⧉ En paralelo", "Varias conversaciones a la vez, repartidas entre agentes, con mapa en vivo", AccentViolet));
        stack.Children.Add(tips);
        hero.Child = stack;
        canvasStack.Children.Add(hero);
    }

    private Border CreateTipChip(string title, string desc, SolidColorBrush accent)
    {
        var card = new Border {
            Background = BgWindow, BorderBrush = BorderSubtle, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(8), Padding = new Thickness(12, 9, 14, 9),
            Margin = new Thickness(0, 0, 10, 8), Width = 240
        };
        var s = new StackPanel();
        s.Children.Add(new TextBlock { Text = title, FontSize = 12.5, FontWeight = FontWeights.SemiBold, Foreground = accent });
        s.Children.Add(new TextBlock { Text = desc, FontSize = 11.5, Foreground = TextSecondary, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 3, 0, 0) });
        card.Child = s;
        return card;
    }

    private void SetupStreamingCanvas(string operation)
    {
        canvasStack.Children.Clear();
        var card = CreateCard(BgWindow, BorderSubtle, new Thickness(16, 14, 16, 14));
        var stack = new StackPanel();
        stack.Children.Add(CreateSectionHeader("RESPUESTA EN DIRECTO", AccentIndigo));
        streamTextBox = CreateSelectableText("", true);
        streamTextBox.Margin = new Thickness(0, 8, 0, 0);
        stack.Children.Add(streamTextBox);
        card.Child = stack;
        canvasStack.Children.Add(card);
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
        var card = CreateCard(BgSurfaceElevated, BorderSubtle, new Thickness(18, 16, 18, 16));
        var stack = new StackPanel();
        string title = operation == "agora" ? "Debate en curso en el Ágora…"
            : operation == "plan" ? "Generando y validando plan DAG…"
            : operation == "detect" ? "Detectando proveedores CLI locales…"
            : operation == "install" ? "Instalando CLI oficial. Consulta el progreso en Registro…"
            : "Ejecutando " + operation + "…";
        stack.Children.Add(new TextBlock { Text = title, FontSize = 14.5, FontWeight = FontWeights.SemiBold, Foreground = TextPrimary });
        stack.Children.Add(new TextBlock {
            Text = "Puedes consultar el progreso en vivo en la pestaña Registro o pulsar Detener en cualquier momento.",
            FontSize = 12, Foreground = TextSecondary, Margin = new Thickness(0, 5, 0, 0), TextWrapping = TextWrapping.Wrap
        });
        card.Child = stack;
        canvasStack.Children.Add(card);
    }

    private void RenderDiagnostics()
    {
        canvasStack.Children.Clear();
        canvasScroll.ScrollToTop();
        try {
            var rows = json.DeserializeObject(rawStdout.ToString()) as object[];
            if (rows == null) return;
            var summary = new StringBuilder("ESTADO DE LOS PROVEEDORES\r\n\r\n");
            canvasStack.Children.Add(CreateSectionHeader("PROVEEDORES DETECTADOS", AccentIndigo));

            foreach (Dictionary<string, object> row in rows) {
                var availability = (Dictionary<string, object>)row["availability"];
                var auth = (Dictionary<string, object>)row["auth"];
                string displayName = Value(row, "display_name");
                string agentKey = Value(row, "agent").ToLowerInvariant();
                if (String.IsNullOrEmpty(agentKey)) {
                    string lower = displayName.ToLowerInvariant();
                    agentKey = lower.Contains("codex") ? "codex" : lower.Contains("claude") ? "claude" : "gemini";
                }
                bool installed = Value(availability, "installed") == "True";
                string authState = Value(auth, "status");
                string version = Value(availability, "version");
                string statusLabel = !installed ? "No instalado"
                    : authState == "authenticated" ? "Sesión iniciada"
                    : authState == "unauthenticated" ? "Sin sesión"
                    : "Autenticación sin confirmar";
                SolidColorBrush pillColor = !installed ? TextMuted
                    : authState == "authenticated" ? AccentEmerald
                    : AccentAmber;

                UpdateSidebarBadge(agentKey, installed, statusLabel, version, pillColor);

                summary.AppendLine(displayName + " — " + (installed ? "Instalado" : "No instalado") + " — " + statusLabel);
                if (!String.IsNullOrEmpty(version)) summary.AppendLine("  Versión: " + version);
                summary.AppendLine();

                var card = CreateCard(BgWindow, BorderSubtle, new Thickness(16, 13, 16, 13));
                card.Margin = new Thickness(0, 8, 0, 0);
                var dock = new DockPanel();
                var pill = CreateBadge(statusLabel, pillColor);
                DockPanel.SetDock(pill, Dock.Right);
                dock.Children.Add(pill);

                var left = new StackPanel();
                left.Children.Add(new TextBlock { Text = displayName, FontSize = 14, FontWeight = FontWeights.SemiBold, Foreground = TextPrimary });
                left.Children.Add(new TextBlock {
                    Text = installed ? ("Versión: " + (String.IsNullOrEmpty(version) ? "detectada" : version)) : "CLI no encontrada en PATH",
                    FontSize = 12, Foreground = TextSecondary, Margin = new Thickness(0, 3, 0, 0)
                });
                dock.Children.Add(left);
                card.Child = dock;
                canvasStack.Children.Add(card);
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
        badge.Action.ToolTip = installed ? "Iniciar sesión con el proveedor oficial" : "Instalar la CLI oficial" + (key == "gemini" ? " y Node.js LTS si hace falta (WinGet)" : "");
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

            // Header Card
            var headerCard = CreateCard(BgSurfaceElevated, AccentViolet, new Thickness(18, 15, 18, 15));
            var hStack = new StackPanel();
            hStack.Children.Add(CreateSectionHeader("◈ ÁGORA MULTIAGENTE", AccentViolet));
            hStack.Children.Add(new TextBlock {
                Text = proposal, FontSize = 15, FontWeight = FontWeights.SemiBold,
                Foreground = TextPrimary, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 6, 0, 10)
            });
            var pills = new WrapPanel();
            foreach (string p in participants) pills.Children.Add(CreateBadge(p.ToUpperInvariant(), ProviderBrush(p)));
            foreach (Dictionary<string, object> s in skipped) {
                string label = Value(s, "agent") + " omitido: " + Value(s, "reason");
                text.AppendLine("Omitido: " + label);
                pills.Children.Add(CreateBadge(label, TextMuted));
            }
            hStack.Children.Add(pills);
            headerCard.Child = hStack;
            canvasStack.Children.Add(headerCard);
            text.AppendLine();

            // Rounds
            foreach (Dictionary<string, object> round in (object[])report["rounds"]) {
                string roundNum = Value(round, "round");
                string kind = Value(round, "kind") == "opening" ? "Posturas iniciales" : "Réplica y debate cruzado";
                string roundTitle = "RONDA " + roundNum + " — " + kind;
                text.AppendLine("=== " + roundTitle + " ===");

                var roundHeading = CreateSectionHeader(roundTitle, TextSecondary);
                roundHeading.Margin = new Thickness(2, 16, 0, 8);
                canvasStack.Children.Add(roundHeading);

                foreach (Dictionary<string, object> c in (object[])round["contributions"]) {
                    string who = Value(c, "agent");
                    bool ok = Value(c, "succeeded") == "True";
                    string body = ok ? Value(c, "response").Trim() : ("ERROR: " + Value(c, "error"));
                    text.AppendLine("[" + who + "] " + body);
                    text.AppendLine();

                    SolidColorBrush accent = ok ? ProviderBrush(who) : AccentRose;
                    var cStack = new StackPanel();
                    var cHead = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 6) };
                    cHead.Children.Add(CreateBadge(who.ToUpperInvariant(), accent));
                    cStack.Children.Add(cHead);
                    cStack.Children.Add(CreateSelectableText(body, false));
                    canvasStack.Children.Add(CreateAccentCard(BgWindow, accent, cStack));
                }
            }

            // Synthesis
            object synthObj;
            if (report.TryGetValue("synthesis", out synthObj) && synthObj is Dictionary<string, object>) {
                var synth = (Dictionary<string, object>)synthObj;
                string moderator = Value(synth, "moderator");
                string summary = Value(synth, "summary").Trim();
                text.AppendLine("=== SÍNTESIS DEL ÁGORA (Moderador: " + moderator + ") ===");
                text.AppendLine(summary);

                var sStack = new StackPanel();
                var sHead = new DockPanel { Margin = new Thickness(0, 0, 0, 8) };
                var modPill = CreateBadge("Moderador: " + moderator, AccentViolet);
                DockPanel.SetDock(modPill, Dock.Right);
                sHead.Children.Add(modPill);
                sHead.Children.Add(new TextBlock {
                    Text = "◈ SÍNTESIS DEL ÁGORA", FontSize = 13, FontWeight = FontWeights.Bold,
                    Foreground = Brush("#C4B5FD"), VerticalAlignment = VerticalAlignment.Center
                });
                sStack.Children.Add(sHead);
                sStack.Children.Add(CreateSelectableText(summary, false));
                var synthCard = CreateAccentCard(BgSurfaceElevated, AccentViolet, sStack);
                synthCard.Margin = new Thickness(0, 14, 0, 0);
                canvasStack.Children.Add(synthCard);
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

            var goalCard = CreateCard(BgSurfaceElevated, AccentSky, new Thickness(18, 15, 18, 15));
            var gStack = new StackPanel();
            gStack.Children.Add(CreateSectionHeader("PLAN DAG VALIDADO", AccentSky));
            gStack.Children.Add(new TextBlock {
                Text = goal, FontSize = 15, FontWeight = FontWeights.SemiBold,
                Foreground = TextPrimary, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 6, 0, 0)
            });
            goalCard.Child = gStack;
            canvasStack.Children.Add(goalCard);

            foreach (Dictionary<string, object> task in (object[])plan["tasks"]) {
                string id = Value(task, "id");
                string title = Value(task, "title");
                string desc = Value(task, "description");
                text.AppendLine(id + " · " + title);
                text.AppendLine(desc);

                var tStack = new StackPanel();
                var titleRow = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 6) };
                titleRow.Children.Add(CreateBadge(id, AccentIndigo));
                titleRow.Children.Add(new TextBlock {
                    Text = title, FontSize = 13.5, FontWeight = FontWeights.SemiBold,
                    Foreground = TextPrimary, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(4, 0, 0, 0)
                });
                tStack.Children.Add(titleRow);
                tStack.Children.Add(CreateSelectableText(desc, false));

                var deps = (object[])task["dependencies"];
                if (deps.Length > 0) {
                    string depText = "Depende de: " + String.Join(", ", deps.Cast<string>());
                    text.AppendLine(depText);
                    tStack.Children.Add(new TextBlock { Text = depText, FontSize = 11.5, Foreground = AccentSky, Margin = new Thickness(0, 6, 0, 0) });
                }
                foreach (string criterion in (object[])task["acceptance_criteria"]) {
                    text.AppendLine("  ✓ " + criterion);
                    tStack.Children.Add(new TextBlock { Text = "✓  " + criterion, FontSize = 12, Foreground = AccentEmerald, Margin = new Thickness(4, 3, 0, 0) });
                }
                var tCard = CreateAccentCard(BgWindow, AccentIndigo, tStack);
                tCard.Margin = new Thickness(0, 10, 0, 0);
                canvasStack.Children.Add(tCard);
                text.AppendLine();
            }

            foreach (Dictionary<string, object> warning in (object[])validated["warnings"]) {
                string msg = Value(warning, "message");
                text.AppendLine("Aviso: " + msg);
                var wCard = CreateAccentCard(BgWindow, AccentAmber,
                    new TextBlock { Text = "Aviso: " + msg, FontSize = 12, Foreground = AccentAmber, TextWrapping = TextWrapping.Wrap });
                wCard.Margin = new Thickness(0, 10, 0, 0);
                canvasStack.Children.Add(wCard);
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

            var banner = CreateCard(BgSurfaceElevated, ok ? AccentEmerald : AccentRose, new Thickness(16, 13, 16, 13));
            banner.Child = CreateSectionHeader(ok ? "✓ PLAN COMPLETADO" : "✕ PLAN CON FALLOS", ok ? AccentEmerald : AccentRose);
            canvasStack.Children.Add(banner);

            foreach (Dictionary<string, object> task in (object[])report["tasks"]) {
                string tid = Value(task, "task_id");
                string state = Value(task, "state");
                string assigned = Value(task, "assigned_agent");
                string worktree = Value(task, "worktree");
                string err = Value(task, "error");
                text.AppendLine(tid + " — " + state + (String.IsNullOrEmpty(assigned) ? "" : " — " + assigned) + (String.IsNullOrEmpty(worktree) ? "" : " [" + worktree + "]") + (String.IsNullOrEmpty(err) ? "" : " (" + err + ")"));

                SolidColorBrush color = state == "completed" ? AccentEmerald : state == "failed" ? AccentRose : TextMuted;
                var s = new StackPanel();
                var row = new StackPanel { Orientation = Orientation.Horizontal };
                row.Children.Add(CreateBadge(tid, AccentIndigo));
                row.Children.Add(CreateBadge(state, color));
                if (!String.IsNullOrEmpty(assigned)) row.Children.Add(CreateBadge(assigned, ProviderBrush(assigned)));
                s.Children.Add(row);
                if (!String.IsNullOrEmpty(worktree)) {
                    s.Children.Add(new TextBlock { Text = "Worktree: " + worktree, FontFamily = new FontFamily("Consolas"), FontSize = 11.5, Foreground = AccentSky, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 6, 0, 0) });
                }
                if (!String.IsNullOrEmpty(err)) {
                    s.Children.Add(new TextBlock { Text = err, FontSize = 12, Foreground = AccentRose, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 6, 0, 0) });
                }
                var card = CreateAccentCard(BgWindow, color, s);
                card.Margin = new Thickness(0, 8, 0, 0);
                canvasStack.Children.Add(card);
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
        try {
            var rows = (object[])json.DeserializeObject(rawStdout.ToString());
            var text = new StringBuilder("SESIONES DEL PROYECTO\r\n\r\n");
            canvasStack.Children.Add(CreateSectionHeader("SESIONES REGISTRADAS (" + rows.Length + ")", AccentIndigo));

            if (rows.Length == 0) {
                text.AppendLine("Todavía no hay sesiones en esta carpeta.");
                var empty = CreateCard(BgWindow, BorderSubtle, new Thickness(16, 14, 16, 14));
                empty.Margin = new Thickness(0, 10, 0, 0);
                empty.Child = new TextBlock { Text = "Todavía no hay sesiones en esta carpeta.", FontSize = 13, Foreground = TextSecondary };
                canvasStack.Children.Add(empty);
            } else {
                foreach (Dictionary<string, object> row in rows) {
                    string id = Value(row, "id");
                    string activeAgent = Value(row, "active_agent");
                    int turns = ((object[])row["turns"]).Length;
                    string cwd = Value(row, "working_dir");
                    text.AppendLine(id + " — " + activeAgent + " | Turnos: " + turns);

                    var card = CreateCard(BgWindow, BorderSubtle, new Thickness(14, 11, 14, 11));
                    card.Margin = new Thickness(0, 8, 0, 0);
                    var s = new StackPanel();
                    var head = new StackPanel { Orientation = Orientation.Horizontal };
                    head.Children.Add(new TextBlock { Text = id, FontFamily = new FontFamily("Consolas"), FontSize = 12, Foreground = TextPrimary, VerticalAlignment = VerticalAlignment.Center });
                    if (!String.IsNullOrEmpty(activeAgent)) {
                        var b = CreateBadge(activeAgent, ProviderBrush(activeAgent));
                        b.Margin = new Thickness(10, 0, 0, 0);
                        head.Children.Add(b);
                    }
                    s.Children.Add(head);
                    s.Children.Add(new TextBlock { Text = "Turnos: " + turns + "  ·  " + cwd, FontSize = 11.5, Foreground = TextSecondary, Margin = new Thickness(0, 4, 0, 0), TextWrapping = TextWrapping.Wrap });
                    card.Child = s;
                    canvasStack.Children.Add(card);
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

        var card = CreateCard(BgWindow, success ? BorderSubtle : AccentRose, new Thickness(16, 14, 16, 14));
        var s = new StackPanel();
        s.Children.Add(CreateSectionHeader(operation.ToUpperInvariant(), success ? AccentEmerald : AccentRose));
        var body = CreateSelectableText(String.IsNullOrWhiteSpace(content) ? "(sin salida)" : content.TrimEnd(), operation == "validate");
        body.Margin = new Thickness(0, 8, 0, 0);
        s.Children.Add(body);
        card.Child = s;
        canvasStack.Children.Add(card);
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
        return AccentIndigo;
    }

    private static Border CreateCard(SolidColorBrush bg, SolidColorBrush border, Thickness padding)
    {
        return new Border {
            Background = bg, BorderBrush = border, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(10), Padding = padding
        };
    }

    private static Border CreateAccentCard(SolidColorBrush bg, SolidColorBrush accent, UIElement content)
    {
        var outer = new Border {
            Background = bg, BorderBrush = BorderSubtle, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(9), Margin = new Thickness(0, 0, 0, 8), ClipToBounds = true
        };
        var inner = new Border {
            BorderBrush = accent, BorderThickness = new Thickness(3, 0, 0, 0),
            Padding = new Thickness(14, 11, 14, 11),
            Child = content
        };
        outer.Child = inner;
        return outer;
    }

    private static TextBlock CreateSectionHeader(string text, SolidColorBrush color)
    {
        return new TextBlock {
            Text = text, FontSize = 11, FontWeight = FontWeights.Bold, Foreground = color
        };
    }

    private static Border CreateBadge(string text, SolidColorBrush color)
    {
        var tint = Color.FromArgb(34, color.Color.R, color.Color.G, color.Color.B);
        return new Border {
            Background = new SolidColorBrush(tint),
            BorderBrush = new SolidColorBrush(Color.FromArgb(95, color.Color.R, color.Color.G, color.Color.B)),
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(6),
            Padding = new Thickness(8, 2, 8, 2),
            Margin = new Thickness(0, 0, 6, 4),
            Child = new TextBlock { Text = text, FontSize = 11, FontWeight = FontWeights.SemiBold, Foreground = color }
        };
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
            int dark = 1;
            DwmSetWindowAttribute(hwnd, 20, ref dark, sizeof(int));
            DwmSetWindowAttribute(hwnd, 19, ref dark, sizeof(int));
            int captionBgr = 0x0017110D; // #0D1117
            DwmSetWindowAttribute(hwnd, 35, ref captionBgr, sizeof(int));
            int textBgr = 0x00F9F5F1; // #F1F5F9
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

    private sealed class ProviderBadge
    {
        public bool? Installed;
        public Button Action;
        public Ellipse Dot;
        public TextBlock Subtitle;
        public SolidColorBrush BrandBrush;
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
