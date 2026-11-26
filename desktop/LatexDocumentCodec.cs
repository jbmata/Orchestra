using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using System.Windows;
using System.Windows.Documents;
using System.Windows.Media;

// Bidirectional LaTeX <-> WPF FlowDocument codec for Orchestra's Overleaf-style Visual/Code editor.
// Preserves preamble, postamble, display math, and any unrecognized LaTeX blocks verbatim.
internal static class LatexDocumentCodec
{
    private const string DefaultPreamble =
        "\\documentclass[11pt,a4paper]{article}\n" +
        "\\usepackage[utf8]{inputenc}\n" +
        "\\usepackage[T1]{fontenc}\n" +
        "\\title{Mi documento}\n" +
        "\\author{}\n" +
        "\\date{}\n";

    internal sealed class ParsedDocument
    {
        public string Preamble = DefaultPreamble;
        public string Postamble = "\\end{document}\n";
        public bool HasDocumentEnvironment = true;
        public bool HasMakeTitle;
        public string Title = "";
        public string Author = "";
        public string Date = "";
        public readonly List<DocBlock> Blocks = new List<DocBlock>();
    }

    internal enum BlockKind
    {
        Paragraph,
        Heading1,
        Heading2,
        Heading3,
        BulletList,
        NumberedList,
        DisplayMath,
        RawLatex
    }

    internal sealed class DocBlock
    {
        public BlockKind Kind;
        public bool Starred;
        public string Text = "";
        public readonly List<string> Items = new List<string>();
    }

    private sealed class InlinePiece
    {
        public string Text = "";
        public bool Bold;
        public bool Italic;
        public bool Underline;
        public bool Code;
        public bool InlineMath;
    }

    private static readonly SolidColorBrush BrushText = FreezeBrush("#18181B");
    private static readonly SolidColorBrush BrushHeading = FreezeBrush("#09090B");
    private static readonly SolidColorBrush BrushCodeBg = FreezeBrush("#F4F4F5");
    private static readonly SolidColorBrush BrushMathFg = FreezeBrush("#1D4ED8");
    private static readonly SolidColorBrush BrushMathBg = FreezeBrush("#EFF6FF");
    private static readonly SolidColorBrush BrushMathBorder = FreezeBrush("#BFDBFE");
    private static readonly SolidColorBrush BrushRawFg = FreezeBrush("#52525B");
    private static readonly SolidColorBrush BrushRawBg = FreezeBrush("#FAFAFA");
    private static readonly SolidColorBrush BrushRawBorder = FreezeBrush("#D4D4D8");

    private static SolidColorBrush FreezeBrush(string hex)
    {
        var b = (SolidColorBrush)new BrushConverter().ConvertFromString(hex);
        b.Freeze();
        return b;
    }

    internal static ParsedDocument ParseLatex(string source)
    {
        string text = NormalizeNewlines(source ?? "");
        var doc = new ParsedDocument();

        int beginIdx = text.IndexOf("\\begin{document}", StringComparison.Ordinal);
        int endIdx = beginIdx >= 0 ? text.IndexOf("\\end{document}", beginIdx + 16, StringComparison.Ordinal) : -1;

        string body;
        if (beginIdx >= 0 && endIdx > beginIdx) {
            doc.HasDocumentEnvironment = true;
            doc.Preamble = text.Substring(0, beginIdx);
            body = text.Substring(beginIdx + "\\begin{document}".Length, endIdx - (beginIdx + "\\begin{document}".Length));
            doc.Postamble = text.Substring(endIdx);
        } else {
            doc.HasDocumentEnvironment = false;
            doc.Preamble = "";
            body = text;
            doc.Postamble = "";
        }

        doc.Title = ExtractCommandArg(doc.Preamble, "title") ?? "";
        doc.Author = ExtractCommandArg(doc.Preamble, "author") ?? "";
        doc.Date = ExtractCommandArg(doc.Preamble, "date") ?? "";

        ParseBodyBlocks(body, doc);
        return doc;
    }

    internal static FlowDocument BuildFlowDocument(ParsedDocument parsed)
    {
        var flow = new FlowDocument {
            FontFamily = new FontFamily("Segoe UI"),
            FontSize = 14,
            Foreground = BrushText,
            PagePadding = new Thickness(0),
            LineHeight = 22
        };

        if (parsed.Blocks.Count == 0) {
            flow.Blocks.Add(CreateStyledParagraph(BlockKind.Paragraph, ""));
            return flow;
        }

        foreach (var block in parsed.Blocks) {
            if (block.Kind == BlockKind.BulletList || block.Kind == BlockKind.NumberedList) {
                var list = new List {
                    MarkerStyle = block.Kind == BlockKind.BulletList ? TextMarkerStyle.Disc : TextMarkerStyle.Decimal,
                    Margin = new Thickness(0, 4, 0, 10),
                    Padding = new Thickness(24, 0, 0, 0)
                };
                foreach (string item in block.Items) {
                    var p = new Paragraph { Margin = new Thickness(0, 2, 0, 4), LineHeight = 22 };
                    PopulateInlines(p.Inlines, item);
                    list.ListItems.Add(new ListItem(p));
                }
                if (list.ListItems.Count == 0) list.ListItems.Add(new ListItem(new Paragraph()));
                flow.Blocks.Add(list);
            } else if (block.Kind == BlockKind.DisplayMath) {
                flow.Blocks.Add(CreateMathParagraph(block.Text));
            } else if (block.Kind == BlockKind.RawLatex) {
                flow.Blocks.Add(CreateRawLatexParagraph(block.Text));
            } else {
                var p = CreateStyledParagraph(block.Kind, null);
                if (block.Starred) p.Tag = GetBlockTag(block.Kind) + "*";
                PopulateInlines(p.Inlines, block.Text);
                flow.Blocks.Add(p);
            }
        }
        return flow;
    }

    internal static Paragraph CreateStyledParagraph(BlockKind kind, string plainText)
    {
        var p = new Paragraph { Foreground = BrushText };
        ApplyBlockKindStyle(p, kind, false);
        if (!String.IsNullOrEmpty(plainText)) p.Inlines.Add(new Run(plainText));
        return p;
    }

    internal static Paragraph CreateMathParagraph(string formula)
    {
        var p = new Paragraph {
            Tag = "math-display",
            FontFamily = new FontFamily("Consolas"),
            FontSize = 13.5,
            Foreground = BrushMathFg,
            Background = BrushMathBg,
            BorderBrush = BrushMathBorder,
            BorderThickness = new Thickness(3, 0, 0, 0),
            Padding = new Thickness(12, 8, 12, 8),
            Margin = new Thickness(0, 8, 0, 10),
            TextAlignment = TextAlignment.Center,
            LineHeight = 20
        };
        p.Inlines.Add(new Run((formula ?? "").Trim()));
        return p;
    }

    internal static Paragraph CreateRawLatexParagraph(string rawLatex)
    {
        var p = new Paragraph {
            Tag = "raw-latex",
            FontFamily = new FontFamily("Consolas"),
            FontSize = 12,
            Foreground = BrushRawFg,
            Background = BrushRawBg,
            BorderBrush = BrushRawBorder,
            BorderThickness = new Thickness(3, 0, 0, 0),
            Padding = new Thickness(10, 6, 10, 6),
            Margin = new Thickness(0, 6, 0, 8),
            LineHeight = 18
        };
        p.Inlines.Add(new Run((rawLatex ?? "").TrimEnd()));
        return p;
    }

    internal static void ApplyBlockKindStyle(Paragraph p, BlockKind kind, bool starred)
    {
        p.Tag = GetBlockTag(kind) + (starred ? "*" : "");
        p.Background = Brushes.Transparent;
        p.BorderBrush = Brushes.Transparent;
        p.BorderThickness = new Thickness(0);
        p.Padding = new Thickness(0);
        p.TextAlignment = TextAlignment.Left;

        if (kind == BlockKind.Heading1) {
            p.FontFamily = new FontFamily("Segoe UI");
            p.FontSize = 20;
            p.FontWeight = FontWeights.SemiBold;
            p.Foreground = BrushHeading;
            p.Margin = new Thickness(0, 14, 0, 6);
            p.LineHeight = 28;
        } else if (kind == BlockKind.Heading2) {
            p.FontFamily = new FontFamily("Segoe UI");
            p.FontSize = 16.5;
            p.FontWeight = FontWeights.SemiBold;
            p.Foreground = BrushHeading;
            p.Margin = new Thickness(0, 12, 0, 5);
            p.LineHeight = 24;
        } else if (kind == BlockKind.Heading3) {
            p.FontFamily = new FontFamily("Segoe UI");
            p.FontSize = 14.5;
            p.FontWeight = FontWeights.SemiBold;
            p.Foreground = BrushHeading;
            p.Margin = new Thickness(0, 10, 0, 4);
            p.LineHeight = 22;
        } else if (kind == BlockKind.DisplayMath) {
            p.Tag = "math-display";
            p.FontFamily = new FontFamily("Consolas");
            p.FontSize = 13.5;
            p.FontWeight = FontWeights.Normal;
            p.Foreground = BrushMathFg;
            p.Background = BrushMathBg;
            p.BorderBrush = BrushMathBorder;
            p.BorderThickness = new Thickness(3, 0, 0, 0);
            p.Padding = new Thickness(12, 8, 12, 8);
            p.Margin = new Thickness(0, 8, 0, 10);
            p.TextAlignment = TextAlignment.Center;
            p.LineHeight = 20;
        } else if (kind == BlockKind.RawLatex) {
            p.Tag = "raw-latex";
            p.FontFamily = new FontFamily("Consolas");
            p.FontSize = 12;
            p.FontWeight = FontWeights.Normal;
            p.Foreground = BrushRawFg;
            p.Background = BrushRawBg;
            p.BorderBrush = BrushRawBorder;
            p.BorderThickness = new Thickness(3, 0, 0, 0);
            p.Padding = new Thickness(10, 6, 10, 6);
            p.Margin = new Thickness(0, 6, 0, 8);
            p.LineHeight = 18;
        } else {
            p.FontFamily = new FontFamily("Segoe UI");
            p.FontSize = 14;
            p.FontWeight = FontWeights.Normal;
            p.Foreground = BrushText;
            p.Margin = new Thickness(0, 0, 0, 8);
            p.LineHeight = 22;
        }
    }

    internal static string SerializeFlowDocument(FlowDocument flow, ParsedDocument meta, string title, string author, string date, bool includeMakeTitle)
    {
        var sb = new StringBuilder();
        bool hasEnv = meta == null || meta.HasDocumentEnvironment;

        if (hasEnv) {
            string preamble = meta != null && !String.IsNullOrEmpty(meta.Preamble) ? meta.Preamble : DefaultPreamble;
            preamble = UpsertPreambleCommand(preamble, "title", EscapeLatexText(title ?? ""), !String.IsNullOrWhiteSpace(title) || includeMakeTitle);
            preamble = UpsertPreambleCommand(preamble, "author", EscapeLatexText(author ?? ""), !String.IsNullOrWhiteSpace(author) || includeMakeTitle);
            preamble = UpsertPreambleCommand(preamble, "date", EscapeLatexText(date ?? ""), !String.IsNullOrWhiteSpace(date) || includeMakeTitle);
            sb.Append(preamble);
            if (preamble.Length > 0 && !preamble.EndsWith("\n", StringComparison.Ordinal)) sb.Append('\n');
            sb.Append("\\begin{document}\n");
            if (includeMakeTitle) sb.Append("\\maketitle\n");
        }

        bool firstBlock = true;
        foreach (Block block in flow.Blocks) {
            string chunk = SerializeBlock(block);
            if (chunk == null) continue;
            if (!firstBlock) sb.Append('\n');
            sb.Append(chunk);
            if (!chunk.EndsWith("\n", StringComparison.Ordinal)) sb.Append('\n');
            firstBlock = false;
        }

        if (hasEnv) {
            string post = meta != null && !String.IsNullOrEmpty(meta.Postamble) ? meta.Postamble : "\\end{document}\n";
            sb.Append(post);
            if (!post.EndsWith("\n", StringComparison.Ordinal)) sb.Append('\n');
        }
        return sb.ToString();
    }

    private static string SerializeBlock(Block block)
    {
        var list = block as List;
        if (list != null) {
            string env = list.MarkerStyle == TextMarkerStyle.Decimal ? "enumerate" : "itemize";
            var items = new List<string>();
            foreach (ListItem li in list.ListItems) {
                var itemText = new StringBuilder();
                foreach (Block child in li.Blocks) {
                    var cp = child as Paragraph;
                    if (cp != null) {
                        if (itemText.Length > 0) itemText.Append(' ');
                        itemText.Append(SerializeInlines(cp.Inlines));
                    }
                }
                items.Add("  \\item " + itemText.ToString().Trim());
            }
            if (items.Count == 0) return null;
            return "\\begin{" + env + "}\n" + String.Join("\n", items) + "\n\\end{" + env + "}";
        }

        var p = block as Paragraph;
        if (p == null) return null;

        string tag = p.Tag as string ?? "p";
        if (tag == "raw-latex") {
            string raw = new TextRange(p.ContentStart, p.ContentEnd).Text.TrimEnd('\r', '\n');
            return String.IsNullOrWhiteSpace(raw) ? null : raw;
        }
        if (tag == "math-display") {
            string math = new TextRange(p.ContentStart, p.ContentEnd).Text.Trim();
            return String.IsNullOrEmpty(math) ? null : "\\[ " + math + " \\]";
        }

        string content = SerializeInlines(p.Inlines).Trim();
        if (String.IsNullOrEmpty(content)) return null;

        if (tag == "h1") return "\\section{" + content + "}";
        if (tag == "h1*") return "\\section*{" + content + "}";
        if (tag == "h2") return "\\subsection{" + content + "}";
        if (tag == "h2*") return "\\subsection*{" + content + "}";
        if (tag == "h3") return "\\subsubsection{" + content + "}";
        if (tag == "h3*") return "\\subsubsection*{" + content + "}";
        return content;
    }

    private static string SerializeInlines(InlineCollection inlines)
    {
        var sb = new StringBuilder();
        foreach (Inline inline in inlines) AppendInlineLatex(sb, inline, false, false, false, false);
        return sb.ToString();
    }

    private static void AppendInlineLatex(StringBuilder sb, Inline inline, bool inheritedBold, bool inheritedItalic, bool inheritedUnderline, bool inheritedCode)
    {
        if (inline is LineBreak) {
            sb.Append("\\\\\n");
            return;
        }

        var span = inline as Span;
        if (span != null) {
            bool bold = inheritedBold || span is Bold || span.FontWeight >= FontWeights.SemiBold;
            bool italic = inheritedItalic || span is Italic || span.FontStyle == FontStyles.Italic;
            bool underline = inheritedUnderline || span is Underline || HasUnderline(span.TextDecorations);
            bool code = inheritedCode || IsCodeInline(span);
            foreach (Inline child in span.Inlines) AppendInlineLatex(sb, child, bold, italic, underline, code);
            return;
        }

        var run = inline as Run;
        if (run == null || String.IsNullOrEmpty(run.Text)) return;

        string tag = run.Tag as string;
        if (tag == "inline-math") {
            string m = run.Text.Trim();
            if (m.Length > 0) sb.Append('$').Append(m).Append('$');
            return;
        }

        bool isBold = inheritedBold || run.FontWeight >= FontWeights.SemiBold;
        bool isItalic = inheritedItalic || run.FontStyle == FontStyles.Italic;
        bool isUnderline = inheritedUnderline || HasUnderline(run.TextDecorations);
        bool isCode = inheritedCode || IsCodeInline(run);

        string escaped = EscapeLatexText(run.Text);
        if (isCode) escaped = "\\texttt{" + escaped + "}";
        if (isUnderline) escaped = "\\underline{" + escaped + "}";
        if (isItalic) escaped = "\\textit{" + escaped + "}";
        if (isBold) escaped = "\\textbf{" + escaped + "}";
        sb.Append(escaped);
    }

    private static bool HasUnderline(TextDecorationCollection decorations)
    {
        if (decorations == null) return false;
        foreach (TextDecoration d in decorations) {
            if (d.Location == TextDecorationLocation.Underline) return true;
        }
        return false;
    }

    private static bool IsCodeInline(TextElement el)
    {
        if (String.Equals(el.Tag as string, "inline-code", StringComparison.Ordinal)) return true;
        return el.FontFamily != null && el.FontFamily.Source.IndexOf("Consolas", StringComparison.OrdinalIgnoreCase) >= 0;
    }

    private static string GetBlockTag(BlockKind kind)
    {
        switch (kind) {
            case BlockKind.Heading1: return "h1";
            case BlockKind.Heading2: return "h2";
            case BlockKind.Heading3: return "h3";
            case BlockKind.DisplayMath: return "math-display";
            case BlockKind.RawLatex: return "raw-latex";
            default: return "p";
        }
    }

    private static void ParseBodyBlocks(string body, ParsedDocument doc)
    {
        string[] lines = NormalizeNewlines(body).Split('\n');
        var paraLines = new List<string>();
        int i = 0;

        Action flushParagraph = delegate {
            if (paraLines.Count == 0) return;
            string joined = String.Join("\n", paraLines).Trim();
            paraLines.Clear();
            if (!String.IsNullOrEmpty(joined)) {
                doc.Blocks.Add(new DocBlock { Kind = BlockKind.Paragraph, Text = joined });
            }
        };

        while (i < lines.Length) {
            string rawLine = lines[i];
            string trimmed = rawLine.Trim();

            if (String.IsNullOrEmpty(trimmed)) {
                flushParagraph();
                i++;
                continue;
            }

            if (trimmed == "\\maketitle") {
                flushParagraph();
                doc.HasMakeTitle = true;
                i++;
                continue;
            }

            // Full-line comment -> preserve as raw LaTeX
            if (trimmed.StartsWith("%", StringComparison.Ordinal)) {
                flushParagraph();
                var commentLines = new List<string>();
                while (i < lines.Length && lines[i].Trim().StartsWith("%", StringComparison.Ordinal)) {
                    commentLines.Add(lines[i]);
                    i++;
                }
                doc.Blocks.Add(new DocBlock { Kind = BlockKind.RawLatex, Text = String.Join("\n", commentLines) });
                continue;
            }

            // Section headings
            DocBlock heading;
            if (TryParseHeading(trimmed, out heading)) {
                flushParagraph();
                doc.Blocks.Add(heading);
                i++;
                continue;
            }

            // Display math \[ ... \]
            if (trimmed.StartsWith("\\[", StringComparison.Ordinal)) {
                flushParagraph();
                var mathBuf = new StringBuilder();
                string after = trimmed.Substring(2);
                int closeIdx = after.IndexOf("\\]", StringComparison.Ordinal);
                if (closeIdx >= 0) {
                    mathBuf.Append(after.Substring(0, closeIdx).Trim());
                    i++;
                } else {
                    if (!String.IsNullOrWhiteSpace(after)) mathBuf.AppendLine(after.Trim());
                    i++;
                    while (i < lines.Length) {
                        string ml = lines[i];
                        int endPos = ml.IndexOf("\\]", StringComparison.Ordinal);
                        if (endPos >= 0) {
                            string beforeEnd = ml.Substring(0, endPos).Trim();
                            if (beforeEnd.Length > 0) mathBuf.Append(beforeEnd);
                            i++;
                            break;
                        }
                        mathBuf.AppendLine(ml);
                        i++;
                    }
                }
                doc.Blocks.Add(new DocBlock { Kind = BlockKind.DisplayMath, Text = mathBuf.ToString().Trim() });
                continue;
            }

            // Environments (\begin{itemize}, \begin{enumerate}, or any other preserved raw environment)
            Match envMatch = Regex.Match(trimmed, @"^\\begin\{([a-zA-Z0-9_*]+)\}");
            if (envMatch.Success) {
                flushParagraph();
                string envName = envMatch.Groups[1].Value;
                string endMarker = "\\end{" + envName + "}";
                var envLines = new List<string> { rawLine };
                if (!trimmed.Contains(endMarker)) {
                    i++;
                    int depth = 1;
                    while (i < lines.Length && depth > 0) {
                        string cur = lines[i];
                        if (cur.Contains("\\begin{" + envName + "}")) depth++;
                        if (cur.Contains(endMarker)) depth--;
                        envLines.Add(cur);
                        i++;
                    }
                } else {
                    i++;
                }

                if (envName == "itemize" || envName == "enumerate") {
                    var listBlock = new DocBlock {
                        Kind = envName == "itemize" ? BlockKind.BulletList : BlockKind.NumberedList
                    };
                    ParseListItems(String.Join("\n", envLines), envName, listBlock.Items);
                    if (listBlock.Items.Count > 0) doc.Blocks.Add(listBlock);
                    else doc.Blocks.Add(new DocBlock { Kind = BlockKind.RawLatex, Text = String.Join("\n", envLines) });
                } else {
                    doc.Blocks.Add(new DocBlock { Kind = BlockKind.RawLatex, Text = String.Join("\n", envLines) });
                }
                continue;
            }

            // Standalone unknown block command (starts with \ and is not an inline formatting command)
            if (IsStandaloneRawCommand(trimmed)) {
                flushParagraph();
                doc.Blocks.Add(new DocBlock { Kind = BlockKind.RawLatex, Text = rawLine });
                i++;
                continue;
            }

            paraLines.Add(rawLine);
            i++;
        }

        flushParagraph();
    }

    private static bool TryParseHeading(string line, out DocBlock block)
    {
        block = null;
        string[] cmds = { "subsubsection", "subsection", "section" };
        BlockKind[] kinds = { BlockKind.Heading3, BlockKind.Heading2, BlockKind.Heading1 };
        for (int c = 0; c < cmds.Length; c++) {
            string prefix = "\\" + cmds[c];
            if (!line.StartsWith(prefix, StringComparison.Ordinal)) continue;
            int pos = prefix.Length;
            bool starred = false;
            if (pos < line.Length && line[pos] == '*') { starred = true; pos++; }
            if (pos < line.Length && line[pos] == '{') {
                int endBrace = FindMatchingBrace(line, pos);
                if (endBrace == line.Length - 1) {
                    block = new DocBlock {
                        Kind = kinds[c],
                        Starred = starred,
                        Text = line.Substring(pos + 1, endBrace - pos - 1)
                    };
                    return true;
                }
            }
        }
        return false;
    }

    private static bool IsStandaloneRawCommand(string trimmed)
    {
        if (!trimmed.StartsWith("\\", StringComparison.Ordinal)) return false;
        string[] inlineStarts = { "\\textbf{", "\\textit{", "\\emph{", "\\texttt{", "\\underline{" };
        foreach (string prefix in inlineStarts) {
            if (trimmed.StartsWith(prefix, StringComparison.Ordinal)) return false;
        }
        // Single escaped symbol like \% or \$ can start a normal text paragraph.
        if (trimmed.Length >= 2 && !Char.IsLetter(trimmed[1])) return false;
        return true;
    }

    private static void ParseListItems(string envText, string envName, List<string> items)
    {
        int start = envText.IndexOf("\\begin{" + envName + "}", StringComparison.Ordinal);
        int end = envText.LastIndexOf("\\end{" + envName + "}", StringComparison.Ordinal);
        if (start < 0 || end <= start) return;
        string inner = envText.Substring(start + ("\\begin{" + envName + "}").Length, end - (start + ("\\begin{" + envName + "}").Length));
        string[] parts = Regex.Split(inner, @"(?m)^\s*\\item(?:\s+|$)");
        for (int p = 1; p < parts.Length; p++) {
            string cleaned = parts[p].Trim();
            if (cleaned.Length > 0) items.Add(cleaned);
        }
    }

    private static void PopulateInlines(InlineCollection target, string latex)
    {
        var pieces = new List<InlinePiece>();
        ParseInlinePieces(latex ?? "", false, false, false, false, pieces);
        foreach (var piece in pieces) {
            if (String.IsNullOrEmpty(piece.Text)) continue;
            var run = new Run(piece.Text);
            if (piece.InlineMath) {
                run.Tag = "inline-math";
                run.FontFamily = new FontFamily("Consolas");
                run.Foreground = BrushMathFg;
                run.Background = BrushMathBg;
            } else {
                if (piece.Bold) run.FontWeight = FontWeights.Bold;
                if (piece.Italic) run.FontStyle = FontStyles.Italic;
                if (piece.Underline) run.TextDecorations = TextDecorations.Underline;
                if (piece.Code) {
                    run.Tag = "inline-code";
                    run.FontFamily = new FontFamily("Consolas");
                    run.Background = BrushCodeBg;
                }
            }
            target.Add(run);
        }
    }

    private static void ParseInlinePieces(string text, bool bold, bool italic, bool underline, bool code, List<InlinePiece> output)
    {
        var plain = new StringBuilder();
        Action flushPlain = delegate {
            if (plain.Length == 0) return;
            output.Add(new InlinePiece { Text = plain.ToString(), Bold = bold, Italic = italic, Underline = underline, Code = code });
            plain.Clear();
        };

        int i = 0;
        while (i < text.Length) {
            char ch = text[i];

            // Inline math $...$ (but not escaped \$ or $$)
            if (ch == '$' && (i == 0 || text[i - 1] != '\\') && !(i + 1 < text.Length && text[i + 1] == '$')) {
                int end = FindClosingDollar(text, i + 1);
                if (end > i + 1) {
                    flushPlain();
                    output.Add(new InlinePiece { Text = text.Substring(i + 1, end - i - 1), InlineMath = true });
                    i = end + 1;
                    continue;
                }
            }

            if (ch == '\\' && i + 1 < text.Length) {
                // Known inline commands
                string matchedCmd;
                int openBrace;
                if (TryMatchInlineCommand(text, i, out matchedCmd, out openBrace)) {
                    int closeBrace = FindMatchingBrace(text, openBrace);
                    if (closeBrace > openBrace) {
                        flushPlain();
                        string inner = text.Substring(openBrace + 1, closeBrace - openBrace - 1);
                        ParseInlinePieces(
                            inner,
                            bold || matchedCmd == "textbf",
                            italic || matchedCmd == "textit" || matchedCmd == "emph",
                            underline || matchedCmd == "underline",
                            code || matchedCmd == "texttt",
                            output);
                        i = closeBrace + 1;
                        continue;
                    }
                }

                // Escaped special characters
                char next = text[i + 1];
                if (next == '%' || next == '_' || next == '&' || next == '#' || next == '$' || next == '{' || next == '}') {
                    plain.Append(next);
                    i += 2;
                    continue;
                }
            }

            if (ch == '\n') {
                plain.Append(' ');
                i++;
                continue;
            }

            plain.Append(ch);
            i++;
        }

        flushPlain();
    }

    private static bool TryMatchInlineCommand(string text, int start, out string cmd, out int braceIndex)
    {
        cmd = null;
        braceIndex = -1;
        string[] cmds = { "textbf", "textit", "emph", "texttt", "underline" };
        foreach (string c in cmds) {
            string prefix = "\\" + c + "{";
            if (start + prefix.Length <= text.Length && String.Compare(text, start, prefix, 0, prefix.Length, StringComparison.Ordinal) == 0) {
                cmd = c;
                braceIndex = start + prefix.Length - 1;
                return true;
            }
        }
        return false;
    }

    private static int FindClosingDollar(string text, int start)
    {
        for (int i = start; i < text.Length; i++) {
            if (text[i] == '$' && text[i - 1] != '\\') return i;
        }
        return -1;
    }

    private static int FindMatchingBrace(string text, int openIndex)
    {
        if (openIndex < 0 || openIndex >= text.Length || text[openIndex] != '{') return -1;
        int depth = 0;
        for (int i = openIndex; i < text.Length; i++) {
            if (text[i] == '\\' && i + 1 < text.Length) { i++; continue; }
            if (text[i] == '{') depth++;
            else if (text[i] == '}') {
                depth--;
                if (depth == 0) return i;
            }
        }
        return -1;
    }

    private static string ExtractCommandArg(string preamble, string command)
    {
        if (String.IsNullOrEmpty(preamble)) return null;
        string needle = "\\" + command + "{";
        int idx = preamble.IndexOf(needle, StringComparison.Ordinal);
        if (idx < 0) return null;
        int open = idx + needle.Length - 1;
        int close = FindMatchingBrace(preamble, open);
        if (close < 0) return null;
        return UnescapeSimple(preamble.Substring(open + 1, close - open - 1));
    }

    private static string UpsertPreambleCommand(string preamble, string command, string escapedValue, bool insertIfMissing)
    {
        string needle = "\\" + command + "{";
        int idx = preamble.IndexOf(needle, StringComparison.Ordinal);
        if (idx >= 0) {
            int open = idx + needle.Length - 1;
            int close = FindMatchingBrace(preamble, open);
            if (close > open) {
                return preamble.Substring(0, open + 1) + escapedValue + preamble.Substring(close);
            }
        }
        if (!insertIfMissing) return preamble;
        string suffix = preamble.EndsWith("\n", StringComparison.Ordinal) || preamble.Length == 0 ? "" : "\n";
        return preamble + suffix + "\\" + command + "{" + escapedValue + "}\n";
    }

    private static string UnescapeSimple(string text)
    {
        return (text ?? "")
            .Replace("\\%", "%").Replace("\\_", "_").Replace("\\&", "&")
            .Replace("\\#", "#").Replace("\\$", "$").Replace("\\{", "{").Replace("\\}", "}");
    }

    internal static string EscapeLatexText(string text)
    {
        if (String.IsNullOrEmpty(text)) return "";
        var sb = new StringBuilder(text.Length + 8);
        foreach (char c in text) {
            switch (c) {
                case '%': sb.Append("\\%"); break;
                case '&': sb.Append("\\&"); break;
                case '#': sb.Append("\\#"); break;
                case '_': sb.Append("\\_"); break;
                case '$': sb.Append("\\$"); break;
                default: sb.Append(c); break;
            }
        }
        return sb.ToString();
    }

    private static string NormalizeNewlines(string text)
    {
        return text.Replace("\r\n", "\n").Replace('\r', '\n');
    }
}
