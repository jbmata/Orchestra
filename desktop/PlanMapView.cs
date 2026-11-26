using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Shapes;
using System.Windows.Threading;

// Live map of a plan or of parallel conversations, fed with the JSON lines printed by
// `orchestra run-plan --events` / `orchestra parallel --events`. Two views share the same state:
// a dependency graph and one lane per agent on a timeline. Written for the C# 5 compiler that
// ships with .NET Framework 4 (no string interpolation, no null-conditional operators).
internal sealed class PlanMapView : Border
{
    private static readonly SolidColorBrush BgCard = Hex("#FFFFFF");
    private static readonly SolidColorBrush BgPanel = Hex("#F8F8F9");
    private static readonly SolidColorBrush BgElevated = Hex("#EBEBEF");
    private static readonly SolidColorBrush LineBrush = Hex("#E4E4E7");
    private static readonly SolidColorBrush TextPrimary = Hex("#09090B");
    private static readonly SolidColorBrush TextSecondary = Hex("#52525B");
    private static readonly SolidColorBrush TextMuted = Hex("#71717A");
    private static readonly SolidColorBrush Indigo = Hex("#18181B");
    private static readonly SolidColorBrush Emerald = Hex("#16A34A");
    private static readonly SolidColorBrush Amber = Hex("#D97706");
    private static readonly SolidColorBrush Sky = Hex("#2563EB");
    private static readonly SolidColorBrush Rose = Hex("#DC2626");
    private static readonly SolidColorBrush Violet = Hex("#3F3F46");

    private const double NodeWidth = 214;
    private const double NodeHeight = 74;
    private const double ColumnGap = 46;
    private const double RowGap = 16;
    private const double LaneLabelWidth = 96;
    private const double LaneHeight = 46;

    private readonly JavaScriptSerializer json = new JavaScriptSerializer { MaxJsonLength = 16 * 1024 * 1024 };
    private readonly bool conversations;
    private readonly List<MapTask> tasks = new List<MapTask>();
    private readonly Dictionary<string, MapTask> byId = new Dictionary<string, MapTask>();
    private readonly DispatcherTimer timer;

    private DateTime startedAt = DateTime.Now;
    private DateTime? finishedAt;
    private bool planStarted;
    private bool planFinished;
    private bool planSucceeded;
    private bool showLanes;
    private MapTask selected;
    private string reportJson;

    private TextBlock titleText;
    private TextBlock countersText;
    private TextBlock elapsedText;
    private Border finishBanner;
    private TextBlock finishText;
    private Button graphTab;
    private Button lanesTab;
    private Canvas graphCanvas;
    private ScrollViewer graphScroll;
    private ScrollViewer lanesScroll;
    private Canvas lanesCanvas;
    private TextBlock detailTitle;
    private TextBlock detailMeta;
    private TextBox detailOutput;

    internal PlanMapView(bool conversationsMode)
    {
        conversations = conversationsMode;
        Background = Brushes.Transparent;
        BorderThickness = new Thickness(0);
        Padding = new Thickness(0);
        Child = BuildLayout();

        timer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(500) };
        timer.Tick += delegate { Refresh(); };
    }

    // ----- Public surface used by the window and the tests -----

    internal string ReportJson { get { return reportJson; } }
    internal int TaskCount { get { return tasks.Count; } }
    internal int CountIn(string state) { return tasks.Count(t => t.State == state); }
    internal bool ShowingLanes { get { return showLanes; } }
    internal IEnumerable<string> AgentsUsed
    {
        get { return tasks.SelectMany(t => t.Segments).Select(s => s.Agent).Distinct(); }
    }

    internal void ShowLanes(bool lanes)
    {
        showLanes = lanes;
        graphScroll.Visibility = lanes ? Visibility.Collapsed : Visibility.Visible;
        lanesScroll.Visibility = lanes ? Visibility.Visible : Visibility.Collapsed;
        StyleTab(graphTab, !lanes);
        StyleTab(lanesTab, lanes);
        Refresh();
    }

    internal void SelectTask(string taskId)
    {
        MapTask task;
        if (byId.TryGetValue(taskId, out task)) Select(task);
    }

    /// Consume one stdout line. Returns false when the line is not a progress event.
    internal bool HandleLine(string line)
    {
        Dictionary<string, object> message;
        try { message = json.DeserializeObject(line) as Dictionary<string, object>; }
        catch (ArgumentException) { return false; }
        if (message == null) return false;

        string type = Str(message, "type");
        if (type == "") {
            // A plain report from a CLI without --events support.
            if (message.ContainsKey("tasks")) { reportJson = line; return true; }
            return false;
        }

        switch (type) {
            case "plan_started": OnPlanStarted(message); break;
            case "task_attempt_started": OnAttemptStarted(message); break;
            case "task_agent_assigned": OnAgentAssigned(message); break;
            case "task_activity": OnActivity(message); break;
            case "task_attempt_failed": OnAttemptFailed(message); break;
            case "task_finished": OnTaskFinished(message); break;
            case "plan_finished": OnPlanFinished(message); break;
            case "plan_report": reportJson = json.Serialize(message["report"]); break;
            default: return false;
        }
        Refresh();
        return true;
    }

    /// Called when the CLI process exits; fills gaps if events were missing.
    internal void Finish(bool success, bool wasCancelled)
    {
        timer.Stop();
        if (!planStarted && reportJson != null) LoadFromReport();
        foreach (var t in tasks) {
            if (t.State == "queued" || t.State == "waiting" || t.State == "running" || t.State == "retrying") {
                t.State = wasCancelled ? "cancelled" : "failed";
                CloseSegment(t, true);
                if (t.FinishedAt == null) t.FinishedAt = DateTime.Now;
            }
        }
        if (!planFinished) {
            planFinished = true;
            planSucceeded = success && !wasCancelled && tasks.All(t => t.State == "completed");
            finishedAt = DateTime.Now;
        }
        Refresh();
        ShowFinishBanner(wasCancelled);
    }

    /// Plain-text summary used for the copy button and by the tests.
    internal string SummaryText()
    {
        var text = new StringBuilder();
        if (conversations) text.AppendLine(planSucceeded ? "CONVERSACIONES COMPLETADAS" : "CONVERSACIONES CON FALLOS");
        else text.AppendLine(planSucceeded ? "PLAN COMPLETADO" : "PLAN CON FALLOS");
        text.AppendLine();
        foreach (var t in tasks) {
            text.Append(t.Id).Append(" — ").Append(StateLabel(t.State));
            if (t.Agent != null) text.Append(" — ").Append(t.Agent);
            if (t.FinishedAt != null && t.StartedAt != null) text.Append(" — ").Append(Seconds(t.FinishedAt.Value - t.StartedAt.Value));
            text.AppendLine();
            text.AppendLine("  " + t.Title);
            if (!String.IsNullOrEmpty(t.Worktree)) text.AppendLine("  Worktree: " + t.Worktree);
            if (!String.IsNullOrEmpty(t.Error)) text.AppendLine("  Error: " + t.Error);
            string output = t.FinalOutput ?? t.Output.ToString();
            if (!String.IsNullOrWhiteSpace(output)) text.AppendLine("  " + output.Trim().Replace("\n", "\n  "));
            text.AppendLine();
        }
        return text.ToString();
    }

    // ----- Event handlers -----

    private void OnPlanStarted(Dictionary<string, object> m)
    {
        planStarted = true;
        startedAt = DateTime.Now;
        tasks.Clear();
        byId.Clear();
        titleText.Text = Str(m, "goal");
        var list = m.ContainsKey("tasks") ? m["tasks"] as object[] : null;
        if (list != null) {
            foreach (Dictionary<string, object> item in list) {
                var task = new MapTask {
                    Id = Str(item, "task_id"),
                    Title = Str(item, "title"),
                    Dependencies = (item.ContainsKey("dependencies") && item["dependencies"] is object[])
                        ? ((object[])item["dependencies"]).Select(d => d.ToString()).ToList()
                        : new List<string>()
                };
                tasks.Add(task);
                byId[task.Id] = task;
            }
        }
        if (conversations) titleText.Text = tasks.Count + (tasks.Count == 1 ? " conversación" : " conversaciones");
        LayoutGraph();
        timer.Start();
    }

    private void OnAttemptStarted(Dictionary<string, object> m)
    {
        var t = Find(m);
        if (t == null) return;
        t.Attempt = Int(m, "attempt");
        if (t.StartedAt == null) t.StartedAt = DateTime.Now;
        t.State = "waiting";
    }

    private void OnAgentAssigned(Dictionary<string, object> m)
    {
        var t = Find(m);
        if (t == null) return;
        t.Agent = Str(m, "agent");
        t.State = "running";
        if (t.StartedAt == null) t.StartedAt = DateTime.Now;
        t.Segments.Add(new Segment { Agent = t.Agent, Start = DateTime.Now });
        if (t.Attempt > 1) AppendOutput(t, "\n— Intento " + t.Attempt + " con " + t.Agent + " —\n");
    }

    private void OnActivity(Dictionary<string, object> m)
    {
        var t = Find(m);
        var ev = m.ContainsKey("event") ? m["event"] as Dictionary<string, object> : null;
        if (t == null || ev == null) return;
        string kind = Str(ev, "type");
        if (kind == "text_delta") {
            AppendOutput(t, Str(ev, "text"));
            t.HasDelta = true;
        } else if (kind == "message_completed") {
            if (!t.HasDelta) AppendOutput(t, Str(ev, "text"));
            AppendOutput(t, "\n");
            t.HasDelta = false;
        } else if (kind == "tool_call_started") {
            AppendOutput(t, "\n› " + Str(ev, "name") + "\n");
        } else if (kind == "permission_requested") {
            AppendOutput(t, "\n⚑ " + Str(ev, "action") + " — " + Str(ev, "reason") + "\n");
        } else if (kind == "error") {
            AppendOutput(t, "\n✕ " + Str(ev, "message") + "\n");
        }
    }

    private void OnAttemptFailed(Dictionary<string, object> m)
    {
        var t = Find(m);
        if (t == null) return;
        CloseSegment(t, true);
        bool retry = Str(m, "will_retry") == "True";
        AppendOutput(t, "\n✕ " + (String.IsNullOrEmpty(Str(m, "agent")) ? "" : Str(m, "agent") + ": ") + Str(m, "error") + "\n");
        t.State = retry ? "retrying" : t.State;
    }

    private void OnTaskFinished(Dictionary<string, object> m)
    {
        var record = m.ContainsKey("record") ? m["record"] as Dictionary<string, object> : null;
        if (record == null) return;
        MapTask t;
        if (!byId.TryGetValue(Str(record, "task_id"), out t)) return;
        ApplyRecord(t, record);
        CloseSegment(t, t.State != "completed");
        if (selected == null && (t.State == "completed" || t.State == "failed")) Select(t);
        else if (selected == t) Select(t);
    }

    private void OnPlanFinished(Dictionary<string, object> m)
    {
        planFinished = true;
        planSucceeded = Str(m, "succeeded") == "True";
        finishedAt = DateTime.Now;
        timer.Stop();
        ShowFinishBanner(false);
        try { System.Media.SystemSounds.Asterisk.Play(); } catch { }
    }

    private void ApplyRecord(MapTask t, Dictionary<string, object> record)
    {
        t.State = Str(record, "state");
        if (!String.IsNullOrEmpty(Str(record, "assigned_agent"))) t.Agent = Str(record, "assigned_agent");
        t.Error = Str(record, "error");
        t.Worktree = Str(record, "worktree");
        t.SessionId = Str(record, "session_id");
        string output = Str(record, "output");
        if (!String.IsNullOrEmpty(output)) t.FinalOutput = output;
        t.FinishedAt = DateTime.Now;
        if (t.StartedAt == null) t.StartedAt = t.FinishedAt;
    }

    private void LoadFromReport()
    {
        var report = json.DeserializeObject(reportJson) as Dictionary<string, object>;
        if (report == null) return;
        planSucceeded = Str(report, "succeeded") == "True";
        planFinished = true;
        finishedAt = DateTime.Now;
        titleText.Text = Str(report, "goal");
        var list = report.ContainsKey("tasks") ? report["tasks"] as object[] : null;
        if (list == null) return;
        foreach (Dictionary<string, object> record in list) {
            var t = new MapTask { Id = Str(record, "task_id"), Title = Str(record, "title"), Dependencies = new List<string>() };
            if (t.Title == "") t.Title = t.Id;
            tasks.Add(t);
            byId[t.Id] = t;
            ApplyRecord(t, record);
            if (t.Agent != null) t.Segments.Add(new Segment { Agent = t.Agent, Start = startedAt, End = t.FinishedAt, Failed = t.State != "completed" });
        }
        LayoutGraph();
    }

    // ----- Layout -----

    private UIElement BuildLayout()
    {
        var root = new StackPanel();

        var header = new DockPanel { Margin = new Thickness(0, 0, 0, 12) };
        var tabs = new Border {
            Background = BgPanel, BorderBrush = LineBrush, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(5), Padding = new Thickness(2), VerticalAlignment = VerticalAlignment.Center
        };
        var tabRow = new StackPanel { Orientation = Orientation.Horizontal };
        graphTab = Tab("Grafo");
        lanesTab = Tab("Carriles");
        graphTab.Click += delegate { ShowLanes(false); };
        lanesTab.Click += delegate { ShowLanes(true); };
        tabRow.Children.Add(graphTab);
        tabRow.Children.Add(lanesTab);
        tabs.Child = tabRow;
        DockPanel.SetDock(tabs, Dock.Right);
        header.Children.Add(tabs);

        var titles = new StackPanel();
        titles.Children.Add(new TextBlock {
            Text = conversations ? "CONVERSACIONES EN PARALELO" : "EJECUCIÓN DEL PLAN",
            FontSize = 10.5, FontWeight = FontWeights.SemiBold, Foreground = TextMuted
        });
        titleText = new TextBlock { Text = "Preparando…", FontSize = 14.5, FontWeight = FontWeights.SemiBold, Foreground = TextPrimary, TextTrimming = TextTrimming.CharacterEllipsis, Margin = new Thickness(0, 2, 0, 0) };
        titles.Children.Add(titleText);
        var stats = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 4, 0, 0) };
        countersText = new TextBlock { FontSize = 11.5, Foreground = TextSecondary };
        elapsedText = new TextBlock { FontFamily = new FontFamily("Consolas"), FontSize = 11.5, Foreground = TextMuted, Margin = new Thickness(14, 0, 0, 0) };
        stats.Children.Add(countersText);
        stats.Children.Add(elapsedText);
        titles.Children.Add(stats);
        header.Children.Add(titles);
        root.Children.Add(header);

        finishText = new TextBlock { FontSize = 12.5, FontWeight = FontWeights.Medium, Foreground = TextPrimary, TextWrapping = TextWrapping.Wrap };
        finishBanner = new Border {
            CornerRadius = new CornerRadius(5), Padding = new Thickness(12, 8, 12, 8),
            Margin = new Thickness(0, 0, 0, 10), BorderThickness = new Thickness(1),
            Visibility = Visibility.Collapsed, Child = finishText
        };
        root.Children.Add(finishBanner);

        // Map (graph or lanes) on the left, detail of the selected item on the right.
        var body = new Grid { Height = 320 };
        body.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        body.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(310) });

        var mapArea = new Border {
            Background = BgPanel, BorderBrush = LineBrush, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(6), ClipToBounds = true
        };
        var mapGrid = new Grid();
        graphCanvas = new Canvas { Margin = new Thickness(16) };
        graphScroll = new ScrollViewer {
            HorizontalScrollBarVisibility = ScrollBarVisibility.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Content = graphCanvas
        };
        mapGrid.Children.Add(graphScroll);
        lanesCanvas = new Canvas { Margin = new Thickness(12, 10, 14, 10), ClipToBounds = true };
        lanesScroll = new ScrollViewer {
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            Content = lanesCanvas, Visibility = Visibility.Collapsed
        };
        lanesScroll.SizeChanged += delegate { if (showLanes) RenderLanes(); };
        mapGrid.Children.Add(lanesScroll);
        mapArea.Child = mapGrid;
        body.Children.Add(mapArea);

        var detail = new Border {
            Background = BgPanel, BorderBrush = LineBrush, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(6), Padding = new Thickness(12, 10, 12, 12), Margin = new Thickness(10, 0, 0, 0)
        };
        var detailDock = new DockPanel();
        detailTitle = new TextBlock { Text = "Selecciona un nodo para ver su salida.", FontSize = 12.5, FontWeight = FontWeights.SemiBold, Foreground = TextPrimary, TextWrapping = TextWrapping.Wrap };
        detailMeta = new TextBlock { FontSize = 11, Foreground = TextMuted, Margin = new Thickness(0, 3, 0, 8), TextWrapping = TextWrapping.Wrap };
        DockPanel.SetDock(detailTitle, Dock.Top);
        DockPanel.SetDock(detailMeta, Dock.Top);
        detailOutput = new TextBox {
            IsReadOnly = true, AcceptsReturn = true, TextWrapping = TextWrapping.Wrap,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Background = Brushes.Transparent, Foreground = Hex("#27272A"),
            BorderThickness = new Thickness(0), Padding = new Thickness(0),
            FontFamily = new FontFamily("Consolas"), FontSize = 11.5
        };
        var detailOutBox = new Border {
            Background = BgCard, BorderBrush = LineBrush, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(5), Padding = new Thickness(9, 7, 9, 7),
            Child = detailOutput
        };
        detailDock.Children.Add(detailTitle);
        detailDock.Children.Add(detailMeta);
        detailDock.Children.Add(detailOutBox);
        detail.Child = detailDock;
        Grid.SetColumn(detail, 1);
        body.Children.Add(detail);
        root.Children.Add(body);

        StyleTab(graphTab, true);
        StyleTab(lanesTab, false);
        return root;
    }

    private void LayoutGraph()
    {
        var depth = new Dictionary<string, int>();
        foreach (var t in tasks) DepthOf(t, depth, new HashSet<string>());
        int maxDepth = depth.Count == 0 ? 0 : depth.Values.Max();

        if (maxDepth == 0) {
            // Independent conversations: a grid, filled row by row.
            int columns = Math.Max(1, Math.Min(3, tasks.Count));
            for (int i = 0; i < tasks.Count; i++) {
                tasks[i].Column = i % columns;
                tasks[i].Row = i / columns;
            }
        } else {
            var rows = new Dictionary<int, int>();
            foreach (var t in tasks) {
                int column = depth[t.Id];
                int row;
                rows.TryGetValue(column, out row);
                t.Column = column;
                t.Row = row;
                rows[column] = row + 1;
            }
        }

        graphCanvas.Children.Clear();
        // Edges first so nodes are drawn on top.
        foreach (var t in tasks) {
            foreach (var depId in t.Dependencies) {
                MapTask dep;
                if (!byId.TryGetValue(depId, out dep)) continue;
                var edge = new Edge { From = dep, To = t };
                edge.Path = new Polyline { StrokeThickness = 1.6, Stroke = LineBrush };
                edge.Head = new Polygon { Fill = LineBrush };
                double x1 = X(dep) + NodeWidth, y1 = Y(dep) + NodeHeight / 2;
                double x2 = X(t) - 2, y2 = Y(t) + NodeHeight / 2;
                double mid = (x1 + x2) / 2;
                edge.Path.Points = new PointCollection { new Point(x1, y1), new Point(mid, y1), new Point(mid, y2), new Point(x2, y2) };
                edge.Head.Points = new PointCollection { new Point(x2, y2), new Point(x2 - 7, y2 - 4), new Point(x2 - 7, y2 + 4) };
                graphCanvas.Children.Add(edge.Path);
                graphCanvas.Children.Add(edge.Head);
                t.Incoming.Add(edge);
            }
        }
        foreach (var t in tasks) {
            t.Node = BuildNode(t);
            Canvas.SetLeft(t.Node, X(t));
            Canvas.SetTop(t.Node, Y(t));
            graphCanvas.Children.Add(t.Node);
        }
        int maxColumn = tasks.Count == 0 ? 0 : tasks.Max(t => t.Column);
        int maxRow = tasks.Count == 0 ? 0 : tasks.Max(t => t.Row);
        graphCanvas.Width = (maxColumn + 1) * NodeWidth + maxColumn * ColumnGap;
        graphCanvas.Height = (maxRow + 1) * NodeHeight + maxRow * RowGap;
    }

    private int DepthOf(MapTask t, Dictionary<string, int> memo, HashSet<string> visiting)
    {
        int known;
        if (memo.TryGetValue(t.Id, out known)) return known;
        if (!visiting.Add(t.Id)) return 0; // cycles are rejected by the planner; stay safe anyway
        int d = 0;
        foreach (var depId in t.Dependencies) {
            MapTask dep;
            if (byId.TryGetValue(depId, out dep)) d = Math.Max(d, DepthOf(dep, memo, visiting) + 1);
        }
        memo[t.Id] = d;
        return d;
    }

    private static double X(MapTask t) { return t.Column * (NodeWidth + ColumnGap); }
    private static double Y(MapTask t) { return t.Row * (NodeHeight + RowGap); }

    private Border BuildNode(MapTask t)
    {
        var node = new Border {
            Width = NodeWidth, Height = NodeHeight, CornerRadius = new CornerRadius(6),
            BorderThickness = new Thickness(1), Padding = new Thickness(10, 7, 10, 7), Cursor = Cursors.Hand,
            ToolTip = t.Title
        };
        var stack = new StackPanel();
        var top = new DockPanel();
        t.NodeIcon = new TextBlock { FontSize = 13, FontWeight = FontWeights.Bold, Margin = new Thickness(6, 0, 0, 0) };
        DockPanel.SetDock(t.NodeIcon, Dock.Right);
        top.Children.Add(t.NodeIcon);
        top.Children.Add(new TextBlock { Text = t.Id, FontSize = 10.5, FontWeight = FontWeights.Bold, Foreground = TextMuted });
        stack.Children.Add(top);
        stack.Children.Add(new TextBlock {
            Text = t.Title, FontSize = 12.5, FontWeight = FontWeights.SemiBold, Foreground = TextPrimary,
            TextTrimming = TextTrimming.CharacterEllipsis, Margin = new Thickness(0, 1, 0, 3)
        });
        t.NodeMeta = new TextBlock { FontSize = 11, TextTrimming = TextTrimming.CharacterEllipsis };
        stack.Children.Add(t.NodeMeta);
        node.Child = stack;
        node.MouseLeftButtonUp += delegate { Select(t); };
        return node;
    }

    // ----- Rendering -----

    private void Refresh()
    {
        DateTime now = finishedAt ?? DateTime.Now;
        int running = tasks.Count(x => x.State == "running" || x.State == "waiting" || x.State == "retrying");
        int done = tasks.Count(x => x.State == "completed");
        int failed = tasks.Count(x => x.State == "failed" || x.State == "cancelled" || x.State == "skipped");
        int queued = tasks.Count - running - done - failed;
        countersText.Text = running + " en curso  ·  " + done + " completadas  ·  " + failed + " con fallo  ·  " + queued + " en cola";
        elapsedText.Text = Seconds(now - startedAt);

        foreach (var t in tasks) {
            if (t.Node == null) continue;
            var color = StateBrush(t.State);
            t.Node.BorderBrush = color;
            t.Node.Background = t == selected ? BgElevated : BgCard;
            t.NodeIcon.Text = StateIcon(t.State);
            t.NodeIcon.Foreground = color;
            string meta = StateLabel(t.State);
            if (t.Agent != null) meta += " · " + t.Agent;
            if (t.StartedAt != null) meta += " · " + Seconds((t.FinishedAt ?? now) - t.StartedAt.Value);
            t.NodeMeta.Text = meta;
            t.NodeMeta.Foreground = t.Agent != null ? AgentBrush(t.Agent) : TextSecondary;
            foreach (var e in t.Incoming) {
                var edgeColor = e.From.State == "completed" ? Emerald : e.From.State == "failed" ? Rose : LineBrush;
                e.Path.Stroke = edgeColor;
                e.Head.Fill = edgeColor;
            }
        }
        if (showLanes) RenderLanes();
        if (selected != null) UpdateDetailMeta();
    }

    private void RenderLanes()
    {
        DateTime now = finishedAt ?? DateTime.Now;
        var agents = new List<string> { "codex", "claude", "antigravity" };
        foreach (var a in AgentsUsed) if (!agents.Contains(a)) agents.Add(a);

        lanesCanvas.Children.Clear();
        double total = lanesScroll.ActualWidth > 0 ? lanesScroll.ActualWidth - 30 : 640;
        double width = Math.Max(160, total - LaneLabelWidth);
        // The scale grows with the run, starting at 10 s so early bars are already visible.
        double span = Math.Max(10, (now - startedAt).TotalSeconds * 1.15);
        const double axis = 20;
        double lanesBottom = axis + (agents.Count + 1) * LaneHeight;

        for (int i = 0; i <= 4; i++) {
            double x = LaneLabelWidth + width * i / 4.0;
            var tick = new Rectangle { Width = 1, Height = lanesBottom - axis, Fill = Hex("#EAEAEF") };
            Canvas.SetLeft(tick, x);
            Canvas.SetTop(tick, axis);
            lanesCanvas.Children.Add(tick);
            var label = new TextBlock { Text = Math.Round(span * i / 4.0) + " s", FontSize = 10.5, Foreground = TextMuted };
            Canvas.SetLeft(label, Math.Min(x + 3, LaneLabelWidth + width - 30));
            Canvas.SetTop(label, 2);
            lanesCanvas.Children.Add(label);
        }

        int laneIndex = 0;
        foreach (var agent in agents) {
            double laneTop = axis + laneIndex * LaneHeight;
            AddLaneLabel(Capitalize(agent), AgentBrush(agent), laneTop);
            var separator = new Rectangle { Width = LaneLabelWidth + width, Height = 1, Fill = Hex("#E4E4E7") };
            Canvas.SetTop(separator, laneTop + LaneHeight - 1);
            lanesCanvas.Children.Add(separator);

            // Work of the same agent that overlaps in time goes on two thin sub-rows.
            var segs = tasks.SelectMany(t => t.Segments.Where(seg => seg.Agent == agent).Select(seg => new { Task = t, Seg = seg }))
                .OrderBy(x => x.Seg.Start).ToList();
            var rowEnds = new List<DateTime>();
            foreach (var item in segs) {
                DateTime end = item.Seg.End ?? now;
                int sub = rowEnds.FindIndex(e => e <= item.Seg.Start);
                if (sub < 0) { rowEnds.Add(end); sub = rowEnds.Count - 1; } else rowEnds[sub] = end;
                bool stacked = rowEnds.Count > 1;
                double barHeight = stacked ? 17 : 26;
                double top = laneTop + (stacked ? 5 + (sub % 2) * 19 : 10);
                double x = LaneLabelWidth + (item.Seg.Start - startedAt).TotalSeconds / span * width;
                double w = Math.Max(8, (end - item.Seg.Start).TotalSeconds / span * width);
                var brush = AgentBrush(agent);
                bool runningNow = item.Seg.End == null;
                string label = item.Task.Id + "  " + item.Task.Title;
                var bar = new Border {
                    Width = w, Height = barHeight, CornerRadius = new CornerRadius(4),
                    Background = new SolidColorBrush(Color.FromArgb((byte)(runningNow ? 110 : 190), brush.Color.R, brush.Color.G, brush.Color.B)),
                    BorderBrush = item.Seg.Failed ? Rose : brush, BorderThickness = new Thickness(item.Seg.Failed ? 2 : 1),
                    Cursor = Cursors.Hand, ToolTip = item.Task.Id + " · " + item.Task.Title
                };
                if (w >= 90) {
                    bar.Child = new TextBlock {
                        Text = label, FontSize = 10.5, Foreground = Brushes.White, Margin = new Thickness(5, 0, 4, 0),
                        VerticalAlignment = VerticalAlignment.Center, TextTrimming = TextTrimming.CharacterEllipsis
                    };
                } else {
                    // Too narrow for its name: write it after the bar.
                    var outside = new TextBlock { Text = label, FontSize = 10.5, Foreground = brush, MaxWidth = 260, TextTrimming = TextTrimming.CharacterEllipsis };
                    Canvas.SetLeft(outside, x + w + 5);
                    Canvas.SetTop(outside, top + (barHeight - 14) / 2);
                    lanesCanvas.Children.Add(outside);
                }
                var task = item.Task;
                bar.MouseLeftButtonUp += delegate { Select(task); };
                Canvas.SetLeft(bar, x);
                Canvas.SetTop(bar, top);
                lanesCanvas.Children.Add(bar);
            }
            laneIndex++;
        }

        // Tasks that have not reached an agent yet.
        double waitTop = axis + laneIndex * LaneHeight;
        AddLaneLabel("En espera", TextMuted, waitTop);
        double chipX = LaneLabelWidth;
        foreach (var t in tasks.Where(x => x.State == "queued" || x.State == "waiting" || x.State == "retrying")) {
            var chip = new Border {
                CornerRadius = new CornerRadius(4), Padding = new Thickness(6, 1, 6, 1),
                Background = BgElevated, BorderBrush = LineBrush, BorderThickness = new Thickness(1),
                Child = new TextBlock { Text = (t.State == "queued" ? "○ " : t.State == "retrying" ? "↻ " : "… ") + t.Id, FontSize = 10.5, Foreground = TextSecondary }
            };
            Canvas.SetLeft(chip, chipX);
            Canvas.SetTop(chip, waitTop + 12);
            lanesCanvas.Children.Add(chip);
            chipX += 58;
        }
        lanesCanvas.Width = LaneLabelWidth + width;
        lanesCanvas.Height = lanesBottom;
    }

    private void AddLaneLabel(string text, SolidColorBrush color, double top)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal };
        row.Children.Add(new Ellipse { Width = 8, Height = 8, Fill = color, Margin = new Thickness(0, 0, 7, 0), VerticalAlignment = VerticalAlignment.Center });
        row.Children.Add(new TextBlock { Text = text, FontSize = 12, FontWeight = FontWeights.SemiBold, Foreground = TextPrimary, VerticalAlignment = VerticalAlignment.Center });
        Canvas.SetLeft(row, 0);
        Canvas.SetTop(row, top + (LaneHeight - 18) / 2);
        lanesCanvas.Children.Add(row);
    }

    private void ShowFinishBanner(bool wasCancelled)
    {
        if (!planFinished) return;
        int done = CountIn("completed");
        string elapsed = Seconds((finishedAt ?? DateTime.Now) - startedAt);
        SolidColorBrush color = wasCancelled ? Amber : planSucceeded ? Emerald : Rose;
        string what = conversations ? "conversaciones" : "tareas";
        finishText.Text = wasCancelled
            ? "Detenido tras " + elapsed + " · " + done + "/" + tasks.Count + " " + what + " completadas"
            : planSucceeded
                ? "Completado en " + elapsed + " · " + done + "/" + tasks.Count + " " + what + " completadas"
                : "Terminado con fallos en " + elapsed + " · " + done + "/" + tasks.Count + " " + what + " completadas";
        finishText.Foreground = color;
        finishBanner.BorderBrush = color;
        finishBanner.Background = new SolidColorBrush(Color.FromArgb(28, color.Color.R, color.Color.G, color.Color.B));
        finishBanner.Visibility = Visibility.Visible;
    }

    private void Select(MapTask t)
    {
        selected = t;
        detailTitle.Text = t.Id + " · " + t.Title;
        detailOutput.Text = t.FinalOutput != null && t.Output.Length == 0 ? t.FinalOutput : t.Output.ToString();
        detailOutput.ScrollToEnd();
        UpdateDetailMeta();
        Refresh();
    }

    private void UpdateDetailMeta()
    {
        var t = selected;
        var parts = new List<string> { StateLabel(t.State) };
        if (t.Agent != null) parts.Add("agente " + t.Agent);
        if (t.Attempt > 1) parts.Add("intento " + t.Attempt);
        if (!String.IsNullOrEmpty(t.SessionId)) parts.Add("sesión " + t.SessionId);
        if (!String.IsNullOrEmpty(t.Worktree)) parts.Add("worktree " + t.Worktree);
        if (!String.IsNullOrEmpty(t.Error)) parts.Add("error: " + t.Error);
        detailMeta.Text = String.Join("  ·  ", parts);
        detailMeta.Foreground = String.IsNullOrEmpty(t.Error) ? TextSecondary : Rose;
    }

    private void AppendOutput(MapTask t, string text)
    {
        if (String.IsNullOrEmpty(text)) return;
        t.Output.Append(text);
        if (t == selected) {
            detailOutput.AppendText(text);
            detailOutput.ScrollToEnd();
        }
    }

    private static void CloseSegment(MapTask t, bool failed)
    {
        var open = t.Segments.LastOrDefault(s => s.End == null);
        if (open == null) return;
        open.End = DateTime.Now;
        open.Failed = failed;
    }

    // ----- Helpers -----

    private MapTask Find(Dictionary<string, object> m)
    {
        MapTask t;
        return byId.TryGetValue(Str(m, "task_id"), out t) ? t : null;
    }

    private static string Str(Dictionary<string, object> m, string key)
    {
        object v;
        return m.TryGetValue(key, out v) && v != null ? v.ToString() : "";
    }

    private static int Int(Dictionary<string, object> m, string key)
    {
        int n;
        return Int32.TryParse(Str(m, key), out n) ? n : 0;
    }

    private static string Seconds(TimeSpan span)
    {
        double s = Math.Max(0, span.TotalSeconds);
        return s < 60 ? Math.Round(s) + " s" : (int)(s / 60) + " min " + (int)(s % 60) + " s";
    }

    private static string Capitalize(string s)
    {
        return String.IsNullOrEmpty(s) ? s : Char.ToUpperInvariant(s[0]) + s.Substring(1);
    }

    internal static string StateLabel(string state)
    {
        switch (state) {
            case "queued": return "En cola";
            case "waiting": return "Buscando agente";
            case "running": return "En curso";
            case "retrying": return "Reintentando";
            case "completed": return "Completada";
            case "failed": return "Fallida";
            case "skipped": return "Omitida";
            case "cancelled": return "Cancelada";
            default: return state;
        }
    }

    private static string StateIcon(string state)
    {
        switch (state) {
            case "running": return "▶";
            case "waiting": return "…";
            case "retrying": return "↻";
            case "completed": return "✓";
            case "failed": return "✕";
            case "skipped": return "⤼";
            case "cancelled": return "■";
            default: return "○";
        }
    }

    private static SolidColorBrush StateBrush(string state)
    {
        switch (state) {
            case "running": return Indigo;
            case "waiting": return Violet;
            case "retrying": return Amber;
            case "completed": return Emerald;
            case "failed": return Rose;
            case "cancelled": return Amber;
            default: return Hex("#D4D4D8");
        }
    }

    private static SolidColorBrush AgentBrush(string agent)
    {
        string lower = (agent ?? "").ToLowerInvariant();
        if (lower.Contains("codex")) return Emerald;
        if (lower.Contains("claude")) return Amber;
        if (lower.Contains("gemini")) return Sky;
        if (lower.Contains("antigravity")) return Hex("#C026D3");
        return Indigo;
    }

    private Button Tab(string text)
    {
        var b = new Button { Content = text, Padding = new Thickness(11, 4, 11, 4), FontSize = 12, BorderThickness = new Thickness(0), Cursor = Cursors.Hand };
        b.Template = (ControlTemplate)System.Windows.Markup.XamlReader.Parse(
            "<ControlTemplate xmlns=\"http://schemas.microsoft.com/winfx/2006/xaml/presentation\" TargetType=\"Button\">" +
            "<Border Background=\"{TemplateBinding Background}\" CornerRadius=\"6\" Padding=\"{TemplateBinding Padding}\">" +
            "<ContentPresenter HorizontalAlignment=\"Center\" VerticalAlignment=\"Center\"/></Border></ControlTemplate>");
        return b;
    }

    private static void StyleTab(Button b, bool active)
    {
        b.Background = active ? BgElevated : Brushes.Transparent;
        b.Foreground = active ? TextPrimary : TextSecondary;
        b.FontWeight = active ? FontWeights.SemiBold : FontWeights.Normal;
    }

    private static SolidColorBrush Hex(string hex)
    {
        var brush = new SolidColorBrush((Color)ColorConverter.ConvertFromString(hex));
        brush.Freeze();
        return brush;
    }

    private sealed class MapTask
    {
        public string Id;
        public string Title;
        public List<string> Dependencies;
        public string State = "queued";
        public string Agent;
        public int Attempt;
        public DateTime? StartedAt;
        public DateTime? FinishedAt;
        public string Error;
        public string Worktree;
        public string SessionId;
        public string FinalOutput;
        public bool HasDelta;
        public readonly StringBuilder Output = new StringBuilder();
        public readonly List<Segment> Segments = new List<Segment>();
        public readonly List<Edge> Incoming = new List<Edge>();
        public int Column;
        public int Row;
        public Border Node;
        public TextBlock NodeIcon;
        public TextBlock NodeMeta;
    }

    private sealed class Segment
    {
        public string Agent;
        public DateTime Start;
        public DateTime? End;
        public bool Failed;
    }

    private sealed class Edge
    {
        public MapTask From;
        public MapTask To;
        public Polyline Path;
        public Polygon Head;
    }
}
