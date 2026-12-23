#pragma once
#include "highlight.hpp"
#include <QVarLengthArray>
class Editor : public QPlainTextEdit {
    QWidget *gutter;
    QTimer caretHold;
    QMetaObject::Connection changeConnection;
    int changeCount = 0, changePos = 0, changeRemoved = 0;
    QString changeInserted;
    QString rawText() const {
        auto text = document()->toRawText();
        text.replace(QChar::ParagraphSeparator, '\n');
        return text;
    }
    void bindChanges() {
        QObject::disconnect(changeConnection);
        changeConnection = connect(document(), &QTextDocument::contentsChange, this,
                                 [this](int pos, int removed, int added) {
                                     // Qt includes an implicit final paragraph marker in some change
                                     // notifications.
                                     int end = document()->characterCount() - 1;
                                     if (pos > end || pos + added > end) {
                                         changeCount = 2;
                                         changeInserted.clear();
                                         return;
                                     }
                                     if (!extra.isEmpty())
                                         cursor_adjust(extra.data(), extra.size(), pos, removed, added);
                                     if(changeCount!=0){
                                         changeCount=2;changeInserted.clear();return;
                                     }
                                     changeCount=1;changePos=pos;changeRemoved=removed;
                                     if(!added){changeInserted.clear();return;}
                                     QTextCursor c(document());
                                     c.setPosition(pos);
                                     c.setPosition(pos + added, QTextCursor::KeepAnchor);
                                     changeInserted=c.selectedText();
                                     changeInserted.replace(QChar::ParagraphSeparator, '\n');
                                 });
    }
    void *history = history_new();
    void *pager = pager_new();
    bool switching = false;
    QVarLengthArray<int,16> cursorState() const {
        QVarLengthArray<int,16> out;const auto current=textCursor();
        out.reserve(2*(extra.size()+1));out.append(current.anchor());out.append(current.position());
        for(const auto &c:extra){out.append(c.anchor);out.append(c.pos);}
        return out;
    }
    void recordRevision() {
        bool direct = changeCount == 1;
        changeCount = 0;
        QString inserted;
        inserted.swap(changeInserted);
        if (switching)
            return;
        auto cursors = cursorState();
        auto time = QDateTime::currentDateTime().toString(Qt::ISODateWithMs).toUtf8();
        auto record = [&](const QString &data, int pos, int removed) {
            return history_record(history, data.utf16(), data.size(), pos, removed,
                                  document()->characterCount() - 1, time.constData(), cursors.constData(),
                                  cursors.size() / 2);
        };
        if (!direct || !record(inserted, changePos, changeRemoved))
            record(rawText(), -1, 0);
    }
    void restoreRevision(int index) {
        auto cursors = cursorState();
        auto before = searchSnapshot();
        size_t len = 0;
        char *json = nullptr;
        auto *text = history_jump(history, index, cursors.constData(), cursors.size() / 2, &len, &json);
        if (!text)
            return;
        auto state = QJsonDocument::fromJson(take(json)).object();
        switching = true;
        clearCursors();
        auto after = QString::fromUtf16(reinterpret_cast<const char16_t *>(text), len);
        // Preserve unchanged blocks and their syntax formats across history jumps.
        qsizetype start = 0, tail = 0;
        while (start < before.size() && start < after.size() && before[start] == after[start])
            ++start;
        if (start && ((start < before.size() && before[start].isLowSurrogate()) ||
                      (start < after.size() && after[start].isLowSurrogate())))
            --start;
        while (tail < before.size() - start && tail < after.size() - start &&
               before[before.size() - tail - 1] == after[after.size() - tail - 1])
            ++tail;
        if (tail && before[before.size() - tail].isLowSurrogate())
            --tail;
        if (start != before.size() || start != after.size()) {
            QTextCursor edit(document());
            edit.setPosition(start);
            edit.setPosition(before.size() - tail, QTextCursor::KeepAnchor);
            edit.insertText(after.mid(start, after.size() - start - tail));
        }
        applyRanges(QJsonObject{{"ranges", state["cursors"]}});
        document()->setModified(state["modified"].toBool());
        switching = false;
        emit textChanged();
    }
    void replaceDocument(const QString &text, int pos) {
        switching = true;
        clearCursors();
        auto *old = document();
        auto *fresh = new QTextDocument(documentOwner);
        fresh->setDocumentLayout(new QPlainTextDocumentLayout(fresh));
        fresh->setDefaultFont(old->defaultFont());
        fresh->setDocumentMargin(old->documentMargin());
        fresh->setUndoRedoEnabled(false);
        fresh->setPlainText(text);
        highlight->setDocument(nullptr);
        setDocument(fresh);
        bindChanges();
        highlight->setDocument(fresh);
        highlight->watchDocument(fresh);
        highlight->refresh();
        old->deleteLater();
        auto c = textCursor();
        c.setPosition(qBound(0, pos, document()->characterCount() - 1));
        setTextCursor(c);
        document()->setModified(true);
        switching = false;
        changeCount = 0;
        recordRevision();
        emit textChanged();
    }
    QObject *documentOwner = new QObject(this);
    bool numbers = true;
    int activeGutterBlock=-1;
    int gutterWidth() const {
        if(!numbers)return 0;
        int n=blockCount(),digits=2;while(n>=100){n/=10;++digits;}
        return fontMetrics().horizontalAdvance('9')*digits+12;
    }
    void updateGutter() {
        const int w=gutterWidth();
        if(viewportMargins()!=QMargins(w,0,0,0))setViewportMargins(w,0,0,0);
        const auto r=contentsRect();const QRect desired(r.left(),r.top(),w,r.height());
        if(gutter->geometry()!=desired)gutter->setGeometry(desired);
        if(gutter->isHidden()==numbers)gutter->setVisible(numbers);
        activeGutterBlock=textCursor().blockNumber();
        if(numbers)gutter->update();
    }
    void updateActiveGutter(){
        const int now=textCursor().blockNumber(),old=activeGutterBlock;activeGutterBlock=now;
        if(now==old||!numbers||gutter->isHidden()||gutter->rect().isEmpty())return;
        auto b=firstVisibleBlock();if(!b.isValid()){gutter->update();return;}
        const int last=qMax(old,now);const QRect clip=gutter->rect();
        qreal top=blockBoundingGeometry(b).translated(contentOffset()).top();int visited=0;
        while(b.isValid()&&b.blockNumber()<=last&&top<qreal(clip.height())){
            const qreal h=blockBoundingRect(b).height();
            if(++visited>4096||!qIsFinite(top)||!qIsFinite(h)||h<0||(b.isVisible()&&h<=0)){gutter->update();return;}
            if(b.isVisible()&&(b.blockNumber()==old||b.blockNumber()==now)){
                const int y=qFloor(top),bottom=qCeil(top+h);
                const auto dirty=QRect(0,y,clip.width(),bottom-y).intersected(clip);
                if(!dirty.isEmpty())gutter->update(dirty);
            }
            top+=h;b=b.next();
        }
    }
    void drawGutter(const QRect &dirty) {
        const int activeLine = textCursor().blockNumber(), lineHeight = fontMetrics().height();
        QPainter p(gutter);
        p.fillRect(dirty, highlight->dark ? QColor("#303841") : QColor("#f3f4f5"));
        auto block = firstVisibleBlock();
        int top = qRound(blockBoundingGeometry(block).translated(contentOffset()).top());
        while (block.isValid() && top <= dirty.bottom()) {
            int height = qRound(blockBoundingRect(block).height());
            if (block.isVisible() && top + height >= dirty.top()) {
                bool active = block.blockNumber() == activeLine;
                if (active)
                    p.fillRect(0, top, gutter->width(), lineHeight,
                               highlight->dark ? QColor("#454f5a") : QColor("#e0e5ea"));
                p.setPen(active ? (highlight->dark ? QColor("#dce4ed") : QColor("#26323c"))
                                : (highlight->dark ? QColor("#8996a3") : QColor("#77818b")));
                p.drawText(0, top, gutter->width() - 6, lineHeight, Qt::AlignRight | Qt::AlignVCenter,
                           QString::number(block.blockNumber() + 1));
            }
            top += height;
            block = block.next();
        }
    }

protected:
    bool eventFilter(QObject *o, QEvent *e) override {
        if (o == gutter && e->type() == QEvent::Paint) {
            drawGutter(static_cast<QPaintEvent *>(e)->rect());
            return true;
        }
        return QPlainTextEdit::eventFilter(o, e);
    }
    void resizeEvent(QResizeEvent *e) override {
        QPlainTextEdit::resizeEvent(e);
        updateGutter();
        if (!extra.isEmpty())
            paintCursors();
    }
    void paintEvent(QPaintEvent *e) override {
        QPlainTextEdit::paintEvent(e);
        if (caretHold.isActive() && hasFocus() && !isReadOnly()) {
            QPainter p(viewport());
            auto r = cursorRect();
            r.setWidth(qMax(1, cursorWidth()));
            p.fillRect(r, palette().color(QPalette::Text));
        }
        if (extra.isEmpty())
            return;
        QPainter p(viewport());
        p.setPen(QColor("#e8b675"));
        auto [lo, hi] = visibleRange();
        for (auto c : std::as_const(extra))
            if (!c.hasSelection() && c.pos >= lo && c.pos <= hi) {
                auto r = cursorRect(cursor(c));
                p.drawLine(r.topLeft(), r.bottomLeft());
            }
    }

public:
    void setPlainText(const QString &text) {
        switching = true;
        clearCursors();
        document()->setUndoRedoEnabled(false);
        QPlainTextEdit::setPlainText(QString(text).replace(QChar::LineSeparator, '\n'));
        history_free(history);
        history = history_new();
        switching = false;
        recordRevision();
    }
    QByteArray syntaxName;
    EditorView view() {
        auto c = cursorState();
        history_sync(history, c.constData(), c.size() / 2);
        syntaxName = highlight->overrideLanguage.toUtf8();
        return {history, pager, syntaxName.constData(), document()->isModified()};
    }
    QJsonObject page(const QString &path, qint64 request) {
        return QJsonDocument::fromJson(take(pager_run(pager, path.toUtf8().constData(), request, history)))
            .object();
    }
    bool restorePages(const QJsonObject &o) {
        return pager_restore(pager, QJsonDocument(o).toJson(QJsonDocument::Compact).constData());
    }
    quint64 origin(int pos) const { return pager_origin(pager, history, pos); }
    QJsonObject historyJson() const {
        auto c = cursorState();
        return QJsonDocument::fromJson(take(history_export(history, c.constData(), c.size() / 2))).object();
    }
    void loadHistory(const QJsonObject &o) {
        if (o.isEmpty() ||
            !history_load(history, QJsonDocument(o).toJson(QJsonDocument::Compact).constData()))
            return;
        auto active = o["nodes"].toArray().at(o["current"].toInt()).toObject();
        applyRanges(QJsonObject{{"ranges", active["cursors"]}});
    }
    void showHistory(QWidget *panel, QGraphicsView *view) {
        auto info = QJsonDocument::fromJson(take(history_info(history, true))).object();
        auto revisions = info["nodes"].toArray();
        int revision = info["current"].toInt(), savedRevision = info["saved"].toInt();
        auto *scene = view->scene();
        scene->clear();
        auto point = [&](int i) {
            return QPointF(16 + revisions[i].toArray()[2].toInt() * 20, 18 + i * 29);
        };
        for (int i = 0; i < revisions.size(); ++i) {
            int parent = revisions[i].toArray()[0].toInt();
            if (parent < 0)
                continue;
            auto a = point(parent), b = point(i);
            QPainterPath path(a);
            path.cubicTo(a.x(), b.y() - 12, b.x(), a.y() + 12, b.x(), b.y());
            scene->addPath(path, QPen(QColor("#8293a5"), 1.5));
        }
        for (int i = 0; i < revisions.size(); ++i) {
            auto p = point(i);
            QPainterPath marker;
            if (i == revision) {
                marker.moveTo(-5, -7);
                marker.lineTo(6, 0);
                marker.lineTo(-5, 7);
                marker.closeSubpath();
            } else
                marker.addRoundedRect(QRectF(-4, -4, 8, 8), 1.5, 1.5);
            auto *item = scene->addPath(
                marker, QPen(Qt::NoPen),
                i == revision ? QBrush(highlight->dark ? QColor("#f3bd76") : QColor("#8a4c12"))
                              : palette().midlight());
            item->setPos(p);
            item->setData(0, i);
            auto time = revisions[i].toArray()[1].toString().mid(11, 8);
            auto *label = scene->addSimpleText(
                QString("%1   %2%3").arg(i).arg(time).arg(i == savedRevision ? "  saved" : ""));
            auto f = font();
            f.setBold(i == revision);
            label->setFont(f);
            label->setBrush(palette().color(QPalette::Text));
            label->setPos(18 + info["width"].toInt() * 20, p.y() - label->boundingRect().height() / 2);
            label->setData(0, i);
        }
        scene->setSceneRect(scene->itemsBoundingRect().adjusted(-8, -8, 8, 8));
        if (revision >= 0)
            view->ensureVisible(QRectF(point(revision), QSizeF(10, 10)));
        panel->show();
    }
    QString historySignature() const { return QString::fromUtf8(take(history_info(history, false))); }
    void jumpHistory(int i) {
        if (!isReadOnly())
            restoreRevision(i);
    }
    size_t characters(int start, int end) const { return grapheme_count(history, start, end); }
    size_t wordsInBuffer() const {
        if(switching || changeCount) { auto text=rawText(); return utf16_words(text.utf16(),text.size()); }
        size_t len=0; const auto *text=history_text(history,&len); return utf16_words(text,len);
    }
    QString searchSnapshot() const {
        if (switching || changeCount) return rawText();
        size_t size = 0;
        auto *text = history_text(history, &size);
        return QString(reinterpret_cast<const QChar *>(text), qsizetype(size));
    }
    QString toPlainText() const { return searchSnapshot(); }
    ~Editor() override {
        QObject::disconnect(changeConnection);
        history_free(history);
        pager_free(pager);
    }
    void showNumbers(bool enabled) {
        numbers = enabled;
        updateGutter();
    }
    void refreshGutter() { gutter->update(); }
    int visibleGutterWidth() const { return gutterWidth(); }

public:
    std::function<void(const QList<QUrl> &)> fileDrop;
    std::function<void(bool)> pageScroll;
    QList<Selection> extra;
    QTextCursor cursor(Selection s) const {
        QTextCursor c(document());
        c.setPosition(s.anchor);
        c.setPosition(s.pos, QTextCursor::KeepAnchor);
        return c;
    }
    Highlight *highlight;
    QCompleter *completer;
    QStringListModel *words;
    Editor() {
        setFrameShape(QFrame::NoFrame);
        setCenterOnScroll(true);
        setTabStopDistance(32);
        document()->setDocumentMargin(2);
        QFont editorFont("Noto Sans Mono", 10);
        editorFont.setStyleHint(QFont::Monospace);
        setFont(editorFont);
        setLineWrapMode(QPlainTextEdit::WidgetWidth);
        document()->setParent(documentOwner);
        document()->setUndoRedoEnabled(false);
        bindChanges();
        highlight = new Highlight(this);
        highlight->setPaintRange([this]{return highlightPaintRange();});
        gutter = new QWidget(this);
        gutter->setAttribute(Qt::WA_OpaquePaintEvent);
        gutter->installEventFilter(this);
        // Keep the native thumb tracking input, but lay out only the latest position per frame.
        for (auto *bar : {verticalScrollBar(), horizontalScrollBar()}) {
            auto *frame = new QTimer(bar);
            frame->setObjectName("mytedScrollFrame");
            frame->setSingleShot(true);
            frame->setTimerType(Qt::PreciseTimer);
            connect(bar, &QScrollBar::sliderPressed, this, [bar] {
                bar->setTracking(false);
            });
            connect(bar, &QScrollBar::sliderMoved, this, [bar, frame] {
                if (bar->isSliderDown() && bar->value() != bar->sliderPosition() && !frame->isActive())
                    frame->start(int(1000 / qBound(30., bar->screen()->refreshRate(), 240.)));
            });
            connect(frame, &QTimer::timeout, this, [bar] {
                if (bar->value() != bar->sliderPosition())
                    bar->triggerAction(QAbstractSlider::SliderMove);
            });
            connect(bar, &QScrollBar::sliderReleased, this, [bar, frame] {
                frame->stop();
                bar->setValue(bar->sliderPosition());
                bar->setTracking(true);
            });
        }
        connect(verticalScrollBar(), &QScrollBar::valueChanged, this, [this] {
            highlight->viewportAt(firstVisibleBlock().position());
            if (!extra.isEmpty())
                paintCursors();
        });
        connect(this, &QPlainTextEdit::blockCountChanged, this, [this] { updateGutter(); });
        connect(this, &QPlainTextEdit::updateRequest, this, [this](const QRect &rect, int dy) {
            if (dy)
                gutter->scroll(0, dy);
            else
                gutter->update(0, rect.y(), gutter->width(), rect.height());
        });
        caretHold.setSingleShot(true);
        connect(&caretHold, &QTimer::timeout, this, [this] { viewport()->update(cursorRect()); });
        connect(this, &QPlainTextEdit::cursorPositionChanged, this, [this] {
            updateActiveGutter();
            caretHold.start(qMax(500, QApplication::cursorFlashTime()));
            viewport()->update(cursorRect());
        });
        updateGutter();
        connect(this, &QPlainTextEdit::textChanged, this, [this] { recordRevision(); });
        words = new QStringListModel(this);
        completer = new QCompleter(words, this);
        completer->setWidget(this);
        completer->setCaseSensitivity(Qt::CaseInsensitive);
        connect(completer, QOverload<const QString &>::of(&QCompleter::activated), this,
                [this](const QString &word) {
                    auto c = textCursor();
                    c.select(QTextCursor::WordUnderCursor);
                    c.insertText(word);
                    setTextCursor(c);
                });
    }
    QPair<int,int> highlightPaintRange() const {
        const int h=viewport()->height();
        if (!viewport()->isVisible() || h<=0 || viewport()->width()<=0) return {0,0};
        const int all=document()->characterCount();
        auto block=firstVisibleBlock();
        if(!block.isValid()) return {0,all};
        const int begin=block.position();
        int end=begin, visited=0;
        qreal top=blockBoundingGeometry(block).translated(contentOffset()).top();
        if(!qIsFinite(top)) return {0,all};
        while(block.isValid() && top<qreal(h)) {
            const qreal height=blockBoundingRect(block).height();
            if(++visited>4096 || !qIsFinite(height) || height<0 || (block.isVisible()&&height<=0)) return {0,all};
            if(block.isVisible() && top+height>0) end=block.position()+block.length();
            top+=height;block=block.next();
        }
        const auto bottom=cursorForPosition(QPoint(0,h-1)).block();
        if(bottom.isValid() && bottom.position()>=begin) end=qMax(end,bottom.position()+bottom.length());
        return end>begin?QPair<int,int>{begin,end}:QPair<int,int>{0,all};
    }
    QPair<int, int> visibleRange() const {
        auto last = cursorForPosition(viewport()->rect().bottomRight()).block();
        return {firstVisibleBlock().position(), last.position() + last.length()};
    }
    std::function<void()> cursorCountChanged;
    qsizetype lastCount = 0;
    void paintCursors() {
        if (lastCount != extra.size()) {
            lastCount = extra.size();
            if (cursorCountChanged)
                cursorCountChanged();
        }
        QList<QTextEdit::ExtraSelection> selections;
        if (!extra.isEmpty()) {
            auto [lo, hi] = visibleRange();
            for (auto range : std::as_const(extra)) {
                if (!range.hasSelection() || qMax(range.anchor, range.pos) < lo ||
                    qMin(range.anchor, range.pos) > hi)
                    continue;
                QTextEdit::ExtraSelection s;
                s.cursor = cursor(range);
                s.format.setBackground(palette().highlight());
                selections.append(s);
            }
        }
        setExtraSelections(selections);
        viewport()->update();
    }
    void addNext() {
        auto c = textCursor();
        if (!c.hasSelection()) {
            c.select(QTextCursor::WordUnderCursor);
            setTextCursor(c);
        }
        if (!c.hasSelection())
            return;
        applyRanges(command("next"));
    }
    QList<Selection> matches(const Search &re) {
        auto result = re.run(toPlainText(), Search::All);
        QList<Selection> out;
        out.reserve(result.ranges.size() / 2);
        for (int i = 0; i < result.ranges.size(); i += 2)
            out.append({result.ranges[i], result.ranges[i + 1]});
        return out;
    }
    void selectMatches(QList<Selection> all) {
        if (all.isEmpty())
            return;
        auto first = all.takeFirst();
        extra = std::move(all);
        setTextCursor(cursor(first));
        paintCursors();
    }
    void undo() { jumpHistory(-2); }
    void redo() { jumpHistory(-3); }
    void markSaved() {
        history_saved(history);
        document()->setModified(false);
    }
    void addVertical(bool down) {
        auto all = extra;
        all.prepend(textCursor());
        auto edge = cursor(all[cursor_edge(all.constData(), all.size(), down)]);
        if (!edge.movePosition(down ? QTextCursor::Down : QTextCursor::Up))
            return;
        all.append(edge);
        auto n = cursor_unique(all.data(), all.size());
        all.erase(all.begin() + n, all.end());
        selectMatches(std::move(all));
    }
    QJsonObject command(const char *name) {
        auto c = cursorState();
        return QJsonDocument::fromJson(take(editor_command(history, c.constData(), c.size() / 2, name)))
            .object();
    }
    void applyRanges(const QJsonObject &result) {
        QList<Selection> all;
        for (auto value : result["ranges"].toArray()) {
            auto pair = value.toArray();
            all.append({pair[0].toInt(), pair[1].toInt()});
        }
        selectMatches(std::move(all));
    }
    void splitLines() { applyRanges(command("split")); }
    void selectLine() { applyRanges(command("line")); }
    void lineCommand(const char *op) {
        if (isReadOnly())
            return;
        auto result = command(op);
        auto edits = result["edits"].toArray();
        if (edits.isEmpty())
            return;
        auto positions = cursorState();
        history_sync(history, positions.constData(), positions.size() / 2);
        QTextCursor c(document());
        c.beginEditBlock();
        for (int i = edits.size() - 1; i >= 0; --i) {
            auto edit = edits[i].toArray();
            c.setPosition(edit[0].toInt());
            c.setPosition(edit[1].toInt(), QTextCursor::KeepAnchor);
            c.insertText(edit[2].toString());
        }
        c.endEditBlock();
        if (result.contains("ranges"))
            applyRanges(result);
        else
            paintCursors();
    }
    void duplicate() { lineCommand("duplicate"); }
    void pasteAll() { insertAll(QApplication::clipboard()->text(), !extra.isEmpty()); }
    void selectOccurrences() {
        auto c = textCursor();
        if (!c.hasSelection())
            c.select(QTextCursor::WordUnderCursor);
        if (c.hasSelection())
            selectMatches(
                matches(Search(c.selectedText().replace(QChar::ParagraphSeparator, '\n'), false)));
    }
    void each(std::function<void(QTextCursor &)> fn) {
        auto all = extra;
        all.prepend(textCursor());
        for (auto &range : all) {
            auto c = cursor(range);
            fn(c);
            range = c;
        }
        auto n = cursor_unique(all.data(), all.size());
        all.erase(all.begin() + n, all.end());
        selectMatches(std::move(all));
    }
    void insertAll(const QString &value, bool paste = false) {
        if (isReadOnly())
            return;
        auto positions = cursorState();
        PlanView plan{};
        std::unique_ptr<void, decltype(&edit_free)> owner(edit_prepare(history, positions.constData(),
                                                                       positions.size() / 2, value.utf16(),
                                                                       value.size(), paste, &plan),
                                                          edit_free);
        if (!owner)
            return;
        history_sync(history, positions.constData(), positions.size() / 2);
        auto text = QString::fromUtf16(reinterpret_cast<const char16_t *>(plan.text), plan.len);
        auto first = plan.edits[0].start;
        clearCursors();
        if (plan.replaceDocument)
            replaceDocument(text, first);
        else {
            auto c = textCursor();
            c.beginEditBlock();
            if (plan.combined) {
                c.setPosition(first);
                c.setPosition(plan.edits[plan.count - 1].end, QTextCursor::KeepAnchor);
                c.insertText(text);
            } else {
                for (auto i = plan.count; i > 0; --i) {
                    const auto &edit = plan.edits[i - 1];
                    c.setPosition(edit.start);
                    c.setPosition(edit.end, QTextCursor::KeepAnchor);
                    c.insertText(text.mid(edit.offset, edit.len));
                }
            }
            c.endEditBlock();
        }
        extra.reserve(plan.count - 1);
        for (size_t i = 0; i < plan.count; ++i) {
            const auto &edit = plan.edits[i];
            Selection caret{edit.caret, edit.caret};
            if (edit.primary)
                setTextCursor(cursor(caret));
            else
                extra.append(caret);
        }
        paintCursors();
    }
    void deleteAll(bool backwards, bool word) {
        if (isReadOnly())
            return;
        auto plan =
            command(word ? (backwards ? "eraseLeft" : "eraseRight") : (backwards ? "backspace" : "delete"));
        if (plan.isEmpty())
            return;
        applyRanges(plan);
        insertAll("");
    }
    int replaceAll(Search re, const QString &value, bool captures) {
        if (isReadOnly())
            return 0;
        if (!captures)
            re.flags |= 8;
        auto text = toPlainText();
        auto response = re.run(text, Search::ReplaceAll, {}, value);
        int count = response.count;
        if (count <= 0)
            return count;
        auto &result = response.output;
        result.replace(QChar::LineSeparator, '\n').replace(QChar::ParagraphSeparator, '\n');
        clearCursors();
        auto c = textCursor();
        int pos = c.position();
        if (count > 4096 && text.size() > 262144) {
            replaceDocument(result, pos);
            return count;
        }
        c.beginEditBlock();
        c.select(QTextCursor::Document);
        c.insertText(result);
        c.endEditBlock();
        c.setPosition(qMin(pos, int(result.size())));
        setTextCursor(c);
        return count;
    }
    void clearCursors() {
        extra.clear();
        paintCursors();
    }
    void suggest() {
        auto c = textCursor();
        c.select(QTextCursor::WordUnderCursor);
        auto prefix = c.selectedText();
        QString current;
        size_t len = 0;
        const ushort *text = nullptr;
        if (switching || changeCount) {
            current = rawText();
            text = current.utf16();
            len = size_t(current.size());
        } else {
            text = history_text(history, &len);
        }
        auto data = QJsonDocument::fromJson(
                        take(complete_utf16(text, len, prefix.utf16(), size_t(prefix.size()))))
                        .array();
        QStringList list;
        for (auto v : data)
            list << v.toString();
        words->setStringList(list);
        completer->setCompletionPrefix(prefix);
        if (list.isEmpty()) {
            completer->popup()->hide();
            return;
        }
        auto r = cursorRect();
        r.setWidth(240);
        completer->complete(r);
    }

protected:
    void insertFromMimeData(const QMimeData *data) override {
        if (data->hasText())
            insertAll(data->text(), !extra.isEmpty());
    }
    void wheelEvent(QWheelEvent *e) override {
        if (pageScroll && !(e->modifiers() & Qt::ControlModifier)) {
            auto *bar = verticalScrollBar();
            bool down = e->angleDelta().y() < 0;
            if ((down && bar->value() == bar->maximum()) ||
                (!down && e->angleDelta().y() > 0 && bar->value() == bar->minimum())) {
                pageScroll(down);
                e->accept();
                return;
            }
        }
        QPlainTextEdit::wheelEvent(e);
    }
    void dragEnterEvent(QDragEnterEvent *e) override {
        if (e->mimeData()->hasUrls()) {
            e->acceptProposedAction();
            return;
        }
        QPlainTextEdit::dragEnterEvent(e);
    }
    void dragMoveEvent(QDragMoveEvent *e) override {
        if (e->mimeData()->hasUrls()) {
            e->acceptProposedAction();
            return;
        }
        QPlainTextEdit::dragMoveEvent(e);
    }
    void dropEvent(QDropEvent *e) override {
        if (e->mimeData()->hasUrls() && fileDrop) {
            fileDrop(e->mimeData()->urls());
            e->acceptProposedAction();
            return;
        }
        QPlainTextEdit::dropEvent(e);
    }
    bool multiDrag = false;
    int dragAnchor = 0;
    void mousePressEvent(QMouseEvent *e) override {
        if (e->button() == Qt::LeftButton && (e->modifiers() & (Qt::AltModifier | Qt::ControlModifier))) {
            auto c = cursorForPosition(e->position().toPoint());
            dragAnchor = c.position();
            multiDrag = true;
            auto all = extra;
            all.prepend(textCursor());
            auto n = cursor_toggle(all.data(), all.size(), dragAnchor);
            multiDrag = n > size_t(all.size());
            if (multiDrag)
                all.append(c);
            else
                all.erase(all.begin() + n, all.end());
            selectMatches(std::move(all));
            return;
        }
        extra.clear();
        paintCursors();
        QPlainTextEdit::mousePressEvent(e);
    }
    void mouseMoveEvent(QMouseEvent *e) override {
        if (multiDrag && !extra.isEmpty()) {
            auto c = cursorForPosition(e->position().toPoint());
            int end = c.position();
            c.setPosition(dragAnchor);
            c.setPosition(end, QTextCursor::KeepAnchor);
            extra.last() = c;
            paintCursors();
            return;
        }
        QPlainTextEdit::mouseMoveEvent(e);
    }
    void mouseReleaseEvent(QMouseEvent *e) override {
        if (multiDrag) {
            multiDrag = false;
            return;
        }
        QPlainTextEdit::mouseReleaseEvent(e);
    }
    void inputMethodEvent(QInputMethodEvent *e) override {
        if (!extra.isEmpty() && !e->commitString().isEmpty() && e->replacementLength() == 0 &&
            e->replacementStart() == 0) {
            insertAll(e->commitString());
            e->accept();
            return;
        }
        QPlainTextEdit::inputMethodEvent(e);
    }
    void keyPressEvent(QKeyEvent *e) override {
        if (e->matches(QKeySequence::Undo)) {
            undo();
            return;
        }
        if (e->matches(QKeySequence::Redo)) {
            redo();
            return;
        }
        if (completer->popup()->isVisible() && (e->key() == Qt::Key_Return || e->key() == Qt::Key_Enter ||
                                                e->key() == Qt::Key_Tab || e->key() == Qt::Key_Escape)) {
            e->ignore();
            return;
        }
        if (e->key() == Qt::Key_Escape) {
            extra.clear();
            paintCursors();
            return;
        }
        if (e->key() == Qt::Key_Space && e->modifiers() == Qt::ControlModifier) {
            suggest();
            return;
        }
        if (e->matches(QKeySequence::Copy) || e->matches(QKeySequence::Cut)) {
            bool cut = e->matches(QKeySequence::Cut) && !isReadOnly();
            auto result = command("clipboard");
            QApplication::clipboard()->setText(result["text"].toString());
            if (cut) {
                applyRanges(result);
                insertAll("");
            }
            return;
        }
        if (e->matches(QKeySequence::Paste)) {
            pasteAll();
            return;
        }
        if (!(e->modifiers() & ~Qt::ShiftModifier)) {
            if (e->key() == Qt::Key_Return || e->key() == Qt::Key_Enter) {
                insertAll("\n");
                return;
            }
            if (e->key() == Qt::Key_Backtab) {
                lineCommand("unindent");
                return;
            }
            if (e->key() == Qt::Key_Tab) {
                if (textCursor().hasSelection() ||
                    std::any_of(extra.cbegin(), extra.cend(), [](auto r) { return r.hasSelection(); }))
                    lineCommand("indent");
                else
                    insertAll("\t");
                return;
            }
            if (!e->text().isEmpty() && e->text().front().unicode() >= 32) {
                insertAll(e->text());
                return;
            }
        }
        bool ctrl = e->modifiers() & Qt::ControlModifier;
        if (!(e->modifiers() & ~(Qt::ControlModifier | Qt::ShiftModifier))) {
            if (e->key() == Qt::Key_Backspace || e->key() == Qt::Key_Delete) {
                deleteAll(e->key() == Qt::Key_Backspace, ctrl);
                return;
            }
            if (ctrl && (e->key() == Qt::Key_Left || e->key() == Qt::Key_Right)) {
                bool left = e->key() == Qt::Key_Left, shift = e->modifiers() & Qt::ShiftModifier;
                applyRanges(command(shift ? (left ? "extendLeft" : "extendRight")
                                          : (left ? "wordLeft" : "wordRight")));
                return;
            }
        }
        if (!extra.isEmpty()) {

            auto k = e->key();
            auto mode =
                e->modifiers() & Qt::ShiftModifier ? QTextCursor::KeepAnchor : QTextCursor::MoveAnchor;
            QTextCursor::MoveOperation move = QTextCursor::NoMove;
            if (k == Qt::Key_Left)
                move = QTextCursor::Left;
            if (k == Qt::Key_Right)
                move = QTextCursor::Right;
            if (k == Qt::Key_Up)
                move = QTextCursor::Up;
            if (k == Qt::Key_Down)
                move = QTextCursor::Down;
            if (k == Qt::Key_PageUp || k == Qt::Key_PageDown) {
                int lines = qMax(1, viewport()->height() / fontMetrics().height());
                each([&](auto &c) {
                    c.movePosition(k == Qt::Key_PageUp ? QTextCursor::Up : QTextCursor::Down, mode, lines);
                });
                return;
            }
            if (k == Qt::Key_Home)
                move = ctrl ? QTextCursor::Start : QTextCursor::StartOfLine;
            if (k == Qt::Key_End)
                move = ctrl ? QTextCursor::End : QTextCursor::EndOfLine;
            if (move != QTextCursor::NoMove) {
                each([&](auto &c) {
                    if (c.hasSelection() && mode == QTextCursor::MoveAnchor &&
                        (k == Qt::Key_Left || k == Qt::Key_Right))
                        c.setPosition(k == Qt::Key_Left ? c.selectionStart() : c.selectionEnd());
                    else
                        c.movePosition(move, mode);
                });
                return;
            }
            if (k == Qt::Key_Control || k == Qt::Key_Shift || k == Qt::Key_Alt || k == Qt::Key_Meta)
                return;
            if (!e->text().isEmpty() && e->text().front().unicode() >= 32 &&
                e->modifiers().testFlag(Qt::GroupSwitchModifier)) {
                insertAll(e->text());
                return;
            }
            e->ignore();
            return;
        }
        QPlainTextEdit::keyPressEvent(e);
    }
};
