# Exporting presentations

Presentations can be exported to PDF, HTML, and PowerPoint, to allow easily sharing the slide deck at the end of a presentation.

## PDF

Presentations can be converted into PDF by using [weasyprint](https://pypi.org/project/weasyprint/). Follow their 
[installation instructions](https://doc.courtbouillon.org/weasyprint/stable/first_steps.html) since it may require you 
to install extra dependencies for the tool to work.

> [!note]
> If you were using _presenterm-export_ before it was deprecated, that tool already required _weasyprint_ so it is 
> already installed in whatever virtual env you were using and there's nothing to be done.


After you've installed _weasyprint_, run _presenterm_ with the `--export-pdf` parameter to generate the output PDF:

```bash
presenterm --export-pdf examples/demo.md
```

The output PDF will be placed in `examples/demo.pdf`. Alternatively you can use the `--output` flag to specify where you 
want the output file to be written to.

> [!note]
> If you're using a separate virtual env to install _weasyprint_ just make sure you activate it before running 
> _presenterm_ with the `--export-pdf` parameter.

> [!note]
> If you have [uv](https://github.com/astral-sh/uv) installed you can simply run: 
> ```bash
> uv run --with weasyprint presenterm --export-pdf examples/demo.md
> ```

Slides with speaker notes include a clickable comment icon in the top-right corner of their PDF page. Open the
comment in a PDF viewer to read the note. Add notes with the `speaker_note` comment command:

```markdown
<!-- speaker_note: Remind the audience about this point. -->
```

## HTML

Similarly, using the `--export-html` parameter allows generating a single self contained HTML file that contains all 
images and styles embedded in it. As opposed to PDF exports, this requires no extra dependencies:

```bash
presenterm --export-html examples/demo.md
```

The output file will be placed in `examples/demo.html` but this behavior can be configured via the `--output` flag just 
like for PDF exports.

## PowerPoint

Using the `--export-pptx` parameter generates a PowerPoint (`.pptx`) file that can be opened in PowerPoint, Keynote, 
Google Slides, and LibreOffice Impress. Like HTML exports, this requires no extra dependencies:

```bash
presenterm --export-pptx examples/demo.md
```

The output file will be placed in `examples/demo.pptx`, and just like other exports this can be configured via the 
`--output` flag.

Every slide is rendered into a single 1920x1080 image that covers the entire 16:9 slide, so the result looks exactly 
like the presentation but the text in it can't be edited. A few things behave differently from the other exports:

* The number of columns is always chosen so that the presentation fills a 16:9 slide. Only the number of rows, either 
  taken from your terminal or from `export.dimensions`, is used.
* Every pause starts a new slide, regardless of what `export.pauses` is set to.
* Speaker notes are placed in each slide's notes, which you can see in PowerPoint's notes pane and presenter view.
* Text is drawn using the bundled [JetBrains Mono](https://www.jetbrains.com/lp/mono/) font. Characters that it 
  doesn't contain, like emojis, are drawn as an empty box. See the 
  [settings page](../configuration/settings.md#powerpoint-font) to use a different font.

# Configurable behavior

See the [settings page](../configuration/settings.md#presentation-exports) to see all the configurable behavior around 
presentation exports.
