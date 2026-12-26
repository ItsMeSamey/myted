#pragma once
#include "highlight.hpp"
#include "history_graph.hpp"
#include "surface_palette.hpp"
#include "file_drop.hpp"
#include <QVarLengthArray>
inline void coalesceScrollBar(QScrollBar *bar,QObject *owner,std::function<bool()> alive) {
            auto *frame = new QTimer(bar);
            frame->setObjectName("mytedScrollFrame");
            frame->setSingleShot(true);
            frame->setTimerType(Qt::PreciseTimer);
            auto last=std::make_shared<QElapsedTimer>();
            auto commit=[alive,bar,last]{if(alive()&&bar->value()!=bar->sliderPosition()){last->start();bar->triggerAction(QAbstractSlider::SliderMove);}};
            QObject::connect(bar,&QScrollBar::sliderPressed,owner,[alive,bar,last]{if(alive()){bar->setTracking(false);last->invalidate();}});
            QObject::connect(bar,&QScrollBar::sliderMoved,owner,[alive,bar,frame,last,commit]{
                if(!alive()||!bar->isSliderDown()||bar->value()==bar->sliderPosition())return;
                const qint64 interval=qint64(qMax(1,int(1000/qBound(30.,bar->screen()->refreshRate(),240.))))*1000000;
                if(!last->isValid()||last->nsecsElapsed()>=interval){frame->stop();commit();return;}
                if(!frame->isActive())frame->start(qMax(1,int((interval-last->nsecsElapsed()+999999)/1000000)));
            });
            QObject::connect(frame,&QTimer::timeout,owner,commit);
            QObject::connect(bar, &QScrollBar::sliderReleased, owner, [alive,bar, frame] {
                frame->stop();
                if(!alive())return;
                bar->setValue(bar->sliderPosition());
                bar->setTracking(true);
            });
}

// Keep both common redo chords independent of the platform's preferred
// standard key binding. These are handled by the actual editor, not the
// window when a search/rename field owns keyboard focus.
static QList<QKeySequence> historyRedoKeys(){
    QList<QKeySequence> keys{QKeySequence(QStringLiteral("Ctrl+Y")),QKeySequence(QStringLiteral("Ctrl+Shift+Z"))};
    for(const auto &key:QKeySequence::keyBindings(QKeySequence::Redo))
        if(!keys.contains(key))keys.append(key);
    return keys;
}
static bool historyRedoKey(const QKeyEvent *event){
    auto mods=event->modifiers();mods.setFlag(Qt::KeypadModifier,false);
    return event->matches(QKeySequence::Redo)||
        (mods==Qt::ControlModifier&&event->key()==Qt::Key_Y)||
        (mods==(Qt::ControlModifier|Qt::ShiftModifier)&&event->key()==Qt::Key_Z);
}

class Editor : public QPlainTextEdit {
    QWidget *gutter;
    QTimer caretHold;
    bool retired_=false, visualExposed_=false, highlightViewportQueued_=false;
    bool extraOrdered_=true, extraContainsSelection_=false;
    QPointer<QAbstractItemView> completionPopup;
    QPointer<QLineEdit> renameField;
    QPointer<QMenu> renameMenu, contextMenu;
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
        const QPointer<QTextDocument> owner(document());
        changeConnection = connect(document(), &QTextDocument::contentsChange, this,
                                 [this,owner](int pos, int removed, int added) {
                                     if(retired_||!owner||owner!=document())return;
                                     // Programmatic root/document replacement and revision
                                     // restore explicitly seed/synchronize history afterwards.
                                     // Do not copy an inserted Qt document into changeInserted
                                     // only to discard it while switching.
                                     if(switching){changeCount=0;changeInserted.clear();return;}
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
    quint64 graphEpoch=0;
    void notifyHistory(){if(historyChanged)historyChanged();}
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
        notifyHistory();
    }
    void restoreRevision(int index) {
        if (switching)
            return;
        auto cursors = cursorState();
        const bool unsynced=changeCount!=0;
        const auto before=unsynced?rawText():QString();
        HistoryJump splice{};
        if(!history_jump(history,index,cursors.constData(),cursors.size()/2,
                         unsynced?before.utf16():nullptr,before.size(),&splice))
            return;
        // Copy only the changed slice before any Qt signal can mutate history.
        const QString inserted(reinterpret_cast<const QChar*>(splice.data),qsizetype(splice.inserted));
        auto state = QJsonDocument::fromJson(take(splice.state)).object();
        switching = true;
        clearCursors();
        // The Rust model computes the UTF-16-safe range; unchanged Qt blocks
        // and their layout/foreground formats remain in place.
        if (splice.removed || splice.inserted) {
            QTextCursor edit(document());
            edit.setPosition(int(splice.offset));
            edit.setPosition(int(splice.offset+splice.removed), QTextCursor::KeepAnchor);
            edit.insertText(inserted);
        }
        applyRanges(QJsonObject{{"ranges", state["cursors"]}});
        document()->setModified(state["modified"].toBool());
        // Notify UI even for cursor-only jumps, without treating the restored
        // Rust revision as a fresh Qt edit and rescanning the whole document.
        emit textChanged();
        switching = false;
        notifyHistory();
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
        if(now==old||!visualExposed_||!numbers||gutter->isHidden()||gutter->rect().isEmpty())return;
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
        p.fillRect(dirty, palette().color(QPalette::Base));
        auto block = firstVisibleBlock();
        int top = qRound(blockBoundingGeometry(block).translated(contentOffset()).top());
        while (block.isValid() && top <= dirty.bottom()) {
            int height = qRound(blockBoundingRect(block).height());
            if (block.isVisible() && top + height >= dirty.top()) {
                bool active = block.blockNumber() == activeLine;
                if (active)
                    p.fillRect(0, top, gutter->width(), lineHeight,
                               palette().color(QPalette::AlternateBase));
                p.setPen(palette().color(active?QPalette::Text:QPalette::PlaceholderText));
                p.drawText(0, top, gutter->width() - 6, lineHeight, Qt::AlignRight | Qt::AlignVCenter,
                           QString::number(block.blockNumber() + 1));
            }
            top += height;
            block = block.next();
        }
    }

protected:
    bool eventFilter(QObject *o, QEvent *e) override {
        if(isWindow()&&o==windowHandle()&&e->type()==QEvent::Expose)
            setVisualExposure(windowHandle()->isExposed());
        if (o == gutter && e->type() == QEvent::Paint) {
            drawGutter(static_cast<QPaintEvent *>(e)->rect());
            return true;
        }
        return QPlainTextEdit::eventFilter(o, e);
    }
    void showEvent(QShowEvent *event) override {
        QPlainTextEdit::showEvent(event);
        // Standalone Editor instances (embedding/tests) own their QWindow;
        // production tabs are exposed by the containing Window's filter.
        if(isWindow()&&windowHandle())windowHandle()->installEventFilter(this);
        setVisualExposure(true);
    }
    void hideEvent(QHideEvent *event) override {
        setVisualExposure(false);QPlainTextEdit::hideEvent(event);
    }
    void resizeEvent(QResizeEvent *e) override {
        QPlainTextEdit::resizeEvent(e);
        updateGutter();
        if(visualExposed_&&giantViewportPotential())updateHighlightViewport();
        if (!extra.isEmpty())
            paintCursors(false);
    }
    void paintEvent(QPaintEvent *e) override {
        QPlainTextEdit::paintEvent(e);
        if (caretHold.isActive() && hasFocus() && !isReadOnly() && cursorWidth()>0) {
            QPainter p(viewport());
            auto r = cursorRect();
            r.setWidth(cursorWidth());
            p.fillRect(r, palette().color(QPalette::Text));
        }
        if (extra.isEmpty())
            return;
        QPainter p(viewport());
        p.setPen(palette().color(QPalette::Highlight));
        auto [lo, hi] = visibleRange();
        const auto [first,last]=visibleExtraSpan(lo,hi);
        for(qsizetype i=first;i<last;++i){
            const auto c=extra.at(i);
            if (!c.hasSelection() && c.pos >= lo && c.pos <= hi) {
                auto r = cursorRect(cursor(c));
                p.drawLine(r.topLeft(), r.bottomLeft());
            }
        }
    }

public:
    void setPlainText(const QString &text) {
        switching = true;
        clearCursors();
        document()->setUndoRedoEnabled(false);
        QPlainTextEdit::setPlainText(QString(text).replace(QChar::LineSeparator, '\n'));
        history_free(history);
        history = history_new();++graphEpoch;
        switching = false;
        recordRevision();
    }
    QByteArray syntaxName;
    EditorView view() {
        if (!switching && !changeCount) {
            auto c = cursorState();
            history_sync(history, c.constData(), c.size() / 2);
        }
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
        if (switching || changeCount)
            return QJsonDocument::fromJson(take(history_export(history, nullptr, 0))).object();
        auto c = cursorState();
        return QJsonDocument::fromJson(take(history_export(history, c.constData(), c.size() / 2))).object();
    }
    void loadHistory(const QJsonObject &o) {
        if (o.isEmpty() ||
            !history_load(history, QJsonDocument(o).toJson(QJsonDocument::Compact).constData()))
            return;
        ++graphEpoch;notifyHistory();
        auto active = o["nodes"].toArray().at(o["current"].toInt()).toObject();
        applyRanges(QJsonObject{{"ranges", active["cursors"]}});
    }
    void showHistory(QWidget *panel, HistoryGraph *view) {
        view->sync(this,graphEpoch,history,font(),TedSurface::palette(palette(),TedSurface::Region::Side,true),highlight->dark);panel->show();
    }
    std::function<void()> historyChanged;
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
    SearchResult searchCurrent(const Search &search,Search::Mode mode,QTextCursor cursor={},const QString &replacement={}) const {
        // A synchronous search only borrows the retained UTF-16 history.
        // Background count jobs still own a snapshot; they never borrow live
        // editor memory across a mutation or a thread boundary.
        if(switching||changeCount){auto current=rawText();return search.run(current,mode,cursor,replacement);}
        size_t len=0;const auto *data=history_text(history,&len);
        return search.run(QStringView(reinterpret_cast<const QChar*>(data),qsizetype(len)),mode,cursor,replacement);
    }
    bool retired() const {return retired_;}
    bool ownsRenameField(const QLineEdit *field) const{return !retired_&&renameField==field;}
    void setRenameField(QLineEdit *field) {
        auto old=renameField;
        renameField=field;
        if(old&&old!=field){old->hide();if(old)old->deleteLater();}
    }
    void setRenameMenu(QMenu *menu){if(renameMenu&&renameMenu!=menu)renameMenu->close();renameMenu=menu;}
    void clearRenameMenu(QMenu *menu){if(renameMenu==menu)renameMenu.clear();}
    // The workspace owns the logical lifetime. QObject and its worker
    // resources may survive until DeferredDelete; no retired UI work can
    // mutate history or notify the replacement tab after this point.
    void retire() {
        if(retired_)return;
        retired_=true;
        caretHold.stop();
        for(auto *bar:{verticalScrollBar(),horizontalScrollBar(),displayVerticalBar(),displayHorizontalBar()})
            if(auto *frame=bar->findChild<QTimer*>("mytedScrollFrame"))frame->stop();
        if(completionPopup){
            // A completer popup may be top-level rather than a child of
            // this editor. Tag the private root for the app's input filter.
            completionPopup->setProperty("mytedRetiredInput",true);
            completionPopup->hide();
        }
        completer->setWidget(nullptr);
        if(renameMenu)renameMenu->close();
        if(contextMenu)contextMenu->close();
        setRenameField(nullptr);
        highlight->retire();
        QObject::disconnect(changeConnection);
    }
    ~Editor() override {
        QObject::disconnect(changeConnection);
        history_free(history);
        pager_free(pager);
    }
    void setVisualExposure(bool exposed){
        if(retired_)return;
        const bool visible=exposed&&isVisible()&&!window()->isMinimized()&&(!window()->windowHandle()||window()->windowHandle()->isExposed());
        const bool changed=visualExposed_!=visible;visualExposed_=visible;
        highlight->setPresented(visible);
        if(!visible){
            caretHold.stop();
            for(auto *bar:{displayVerticalBar(),displayHorizontalBar()})
                if(auto *frame=bar->findChild<QTimer*>("mytedScrollFrame"))frame->stop();
        }else{
            if(giantViewportPotential()){
                std::array<int,4> positions{};
                const int count=highlightViewportPositions(positions);
                highlight->viewportAtMany(positions,count);
            }else highlight->viewportAt(highlightViewportStart());
            if(changed&&!extra.isEmpty())paintCursors(false);
        }
    }
    void showNumbers(bool enabled) {
        numbers = enabled;
        updateGutter();
    }
    void refreshGutter() { gutter->update(); }
    int visibleGutterWidth() const { return gutterWidth(); }

public:
    std::function<bool(const QStringList &)> fileDrop;
    std::function<void(bool)> pageScroll;
    // A clipped presentation host supplies smooth pixel scrolling while
    // QPlainTextEdit retains its native lazy visual-line layout and hit test.
    QWidget *scrollHost=nullptr;
    QScrollBar *displayVertical=nullptr,*displayHorizontal=nullptr;
    QScrollBar *displayVerticalBar()const{return displayVertical?displayVertical:verticalScrollBar();}
    QScrollBar *displayHorizontalBar()const{return displayHorizontal?displayHorizontal:horizontalScrollBar();}
    std::function<void(qreal)> pixelScroll;
    std::function<QPair<int,int>()> viewportClip;
    std::function<void()> revealClippedCursor;
    QPair<int,int> clippedRows() const {
        return viewportClip?viewportClip():QPair<int,int>{0,viewport()->height()};
    }
    int currentLineStep() const {
        auto b=firstVisibleBlock();
        const int nominal=qMax(1,fontMetrics().lineSpacing());
        if(!b.isValid())return nominal;
        const qreal top=blockBoundingGeometry(b).translated(contentOffset()).top();
        const auto rect=blockBoundingRect(b);
        auto *layout=b.layout();
        const int local=verticalScrollBar()->value()-b.firstLineNumber();
        if(!layout||local<0||local>=layout->lineCount())return nominal;
        const qreal next=local+1<layout->lineCount()?layout->lineAt(local).naturalTextRect().bottom():rect.height();
        return qIsFinite(top+next)?qMax(1,qRound(top+next)):nominal;
    }

    QList<Selection> extra;
    // Selection order includes the active/drag order, so never sort or copy it.
    // Search matches and many edit plans already have monotonic endpoints.
    // Validate only when that list changes; edits map endpoints monotonically.
    void refreshExtraOrder(){
        extraOrdered_=true;extraContainsSelection_=false;
        int low=std::numeric_limits<int>::min(),high=low;
        for(const auto &c:std::as_const(extra)){
            const int a=qMin(c.anchor,c.pos),b=qMax(c.anchor,c.pos);
            extraOrdered_&=a>=low&&b>=high;
            extraContainsSelection_|=a!=b;
            low=a;high=b;
        }
    }
    QPair<qsizetype,qsizetype> visibleExtraSpan(int lo,int hi)const{
        if(!extraOrdered_)return {0,extra.size()};
        const auto begin=extra.cbegin(),end=extra.cend();
        const auto first=std::lower_bound(begin,end,lo,[](const Selection &c,int p){return qMax(c.anchor,c.pos)<p;});
        const auto last=std::upper_bound(first,end,hi,[](int p,const Selection &c){return p<qMin(c.anchor,c.pos);});
        return {first-begin,last-begin};
    }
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
        highlight->setPresented(false);
        highlight->setPaintRange([this]{return highlightPaintRange();});
        highlight->setGiantPositions([this](std::array<int,4>& positions){return highlightViewportPositions(positions);});
        gutter = new QWidget(this);
        gutter->setAttribute(Qt::WA_OpaquePaintEvent);
        gutter->installEventFilter(this);
        connect(verticalScrollBar(), &QScrollBar::valueChanged, this, [this] {
            if(retired_)return;
            updateHighlightViewport();
            if (!extra.isEmpty())
                paintCursors(false);
        });
        connect(horizontalScrollBar(),&QScrollBar::valueChanged,this,[this]{
            if(retired_)return;
            // Ordinary rows stay within the same bounded syntax window;
            // horizontal scrolling only needs a new request on a giant row.
            if(giantViewportPotential())updateHighlightViewport();
        });
        connect(horizontalScrollBar(),&QScrollBar::rangeChanged,this,[this](int,int){
            // Lazy Qt geometry may discover a giant row after show/resize
            // without changing the current horizontal position at all.
            if(!retired_&&visualExposed_&&giantViewportPotential())updateHighlightViewport();
        });
        connect(this, &QPlainTextEdit::blockCountChanged, this, [this] { updateGutter(); });
        connect(this, &QPlainTextEdit::updateRequest, this, [this](const QRect &rect, int dy) {
            if (dy) {
                gutter->scroll(0, dy);
                if(giantViewportPotential())updateHighlightViewport();
            }
            else
                gutter->update(0, rect.y(), gutter->width(), rect.height());
        });
        caretHold.setSingleShot(true);
        connect(&caretHold, &QTimer::timeout, this, [this] { if(!retired_)viewport()->update(cursorRect()); });
        connect(this, &QPlainTextEdit::cursorPositionChanged, this, [this] {
            if(retired_)return;
            updateActiveGutter();
            if(revealClippedCursor)revealClippedCursor();
            if(visualExposed_&&cursorWidth()>0){caretHold.start(qMax(500, QApplication::cursorFlashTime()));viewport()->update(cursorRect());}
        });
        updateGutter();
        connect(this, &QPlainTextEdit::textChanged, this, [this] { if(!retired_)recordRevision(); });
        words = new QStringListModel(this);
        completer = new QCompleter(words, this);
        completer->setWidget(this);
        completer->setCaseSensitivity(Qt::CaseInsensitive);
        connect(completer, QOverload<const QString &>::of(&QCompleter::activated), this,
                [this](const QString &word) {
                    if(retired_)return;
                    auto c = textCursor();
                    c.select(QTextCursor::WordUnderCursor);
                    c.insertText(word);
                    setTextCursor(c);
                });
    }
    bool giantViewportPotential()const{
        if(!highlight->viewportWindowed())return false;
        const auto block=firstVisibleBlock();
        // In NoWrap a giant row may be visible below an ordinary first row.
        // Use the already known native horizontal extent as the cheap gate;
        // normal documents never walk additional rows to request syntax.
        return (block.isValid()&&block.length()>16384)||
            (lineWrapMode()==QPlainTextEdit::NoWrap&&horizontalScrollBar()->maximum()>16384);
    }
    void updateHighlightViewport(){
        const auto block=firstVisibleBlock();
        if(!giantViewportPotential()){
            // Ordinary scrolling remains constant work, exactly as before.
            highlight->viewportAt(block.isValid()?block.position():0);return;
        }
        // Native scrolling can emit multiple changes in one event batch and
        // may update contentOffset after a scrollbar signal. Admit one giant
        // visual-line hit after native geometry settles, not for each signal.
        if(highlightViewportQueued_)return;
        highlightViewportQueued_=true;
        QTimer::singleShot(0,this,[this]{
            highlightViewportQueued_=false;
            if(!retired_&&viewport()->isVisible()){
                std::array<int,4> positions{};
                const int count=highlightViewportPositions(positions);
                highlight->viewportAtMany(positions,count);
            }
        });
    }
    int highlightViewportStart() const {return highlightBlockViewportStart(firstVisibleBlock());}
    int highlightViewportPositions(std::array<int,4>& positions) const {
        const auto first=firstVisibleBlock();
        positions[0]=highlightBlockViewportStart(first);
        if(!first.isValid()||!giantViewportPotential()||
           lineWrapMode()!=QPlainTextEdit::NoWrap||!viewport()->isVisible())return 1;
        const auto clip=clippedRows();
        if(clip.second<=clip.first)return 1;
        int count=1;
        auto block=first;
        qreal top=blockBoundingGeometry(block).translated(contentOffset()).top();
        // Only already-visible geometry; cap traversal even with a hostile
        // tiny font/oversized viewport. Keep a slot for the caret's giant row.
        const auto caret=textCursor().block();
        for(int visited=0;block.isValid()&&qIsFinite(top)&&top<clip.second&&visited<128;++visited){
            const qreal height=blockBoundingRect(block).height();
            if(!qIsFinite(height)||height<0||(block.isVisible()&&height<=0))break;
            if(block!=first&&block.isVisible()&&top+height>clip.first&&block.length()>16384){
                const int anchor=highlightBlockViewportStart(block);
                if(count<int(positions.size()))positions[count++]=anchor;
                else if(block==caret)positions.back()=anchor;
            }
            top+=height;block=block.next();
        }
        return count;
    }
    int highlightBlockViewportStart(const QTextBlock &block) const {
        if(!block.isValid())return 0;
        // One QTextBlock may span many wrapped visual lines or a very wide
        // unwrapped viewport. Qt's cursorForPosition is a pointer hit test:
        // in the top document margin above the first glyph line it returns
        // the block start even when horizontal scrolling is far inside it.
        if(block.length()<=16384||!highlight->viewportWindowed()||
           !viewport()->isVisible()||viewport()->width()<=0||viewport()->height()<=0)return block.position();
        // QTextLayout::setFormats invalidates its visual lines. Query the
        // actual visible block's geometry first: QPlainTextEdit lazily
        // restores that block's layout, including a far horizontal offset.
        // Checking lineCount before this would return 0 after a syntax pass.
        const auto geometry=blockBoundingGeometry(block);
        const auto origin=geometry.translated(contentOffset()).topLeft();
        auto *layout=block.layout();
        if(!layout||layout->lineCount()<=0)return block.position();
        const auto clip=clippedRows();
        const qreal y=qBound(0,clip.first,viewport()->height()-1)-origin.y();
        const qreal x=1-origin.x();
        if(!qIsFinite(x)||!qIsFinite(y))return block.position();
        // Find the first visual line intersecting the visible top, choosing
        // the nearest line even when that point is in a document/line gap.
        // QTextLayout lines are ordered in y, so a wrapped giant paragraph
        // needs O(log(lines)) geometry lookups instead of a linear scan.
        int lo=0,hi=layout->lineCount()-1;
        while(lo<hi){
            const int mid=lo+(hi-lo)/2;
            const auto line=layout->lineAt(mid);
            if(!line.isValid()||!qIsFinite(line.naturalTextRect().bottom()))return block.position();
            if(line.naturalTextRect().bottom()<=y)lo=mid+1;else hi=mid;
        }
        const auto line=layout->lineAt(lo);
        if(!line.isValid())return block.position();
        // xToCursor consumes layout-space x (including line.x/align), and
        // produces Unicode/grapheme-safe UTF-16 positions. The y-only lookup
        // above bypasses Qt's top-margin failure without width estimates.
        int offset=line.xToCursor(x,QTextLine::CursorBetweenCharacters);
        const int preedit=layout->preeditAreaPosition();
        if(preedit>=0&&offset>preedit)
            offset=qMax(preedit,offset-int(layout->preeditAreaText().size()));
        return block.position()+qBound(0,offset,qMax(0,block.length()-1));
    }
    QPair<int,int> highlightPaintRange() const {
        const auto clip=clippedRows();const int h=clip.second;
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
            if(block.isVisible() && top+height>clip.first) end=block.position()+block.length();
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
    void paintCursors(bool repaint=true,bool orderChanged=true) {
        if(repaint&&orderChanged)refreshExtraOrder();
        if(lastCount!=extra.size()){lastCount=extra.size();if(cursorCountChanged)cursorCountChanged();}
        // Caret-only multicursors do not need selection allocation on a scroll.
        // Rebuild Qt selections only if the visible selected anchors changed;
        // Qt already scrolls existing pixels and paints exposed strips.
        const auto previous=extraSelections();
        // Monotonic edits can collapse a selection to a caret, never turn a
        // caret into a selection. A cached true is thus only conservative.
        if(extraContainsSelection_&&!extra.isEmpty()){
            const auto [lo,hi]=visibleRange();
            const auto [first,last]=visibleExtraSpan(lo,hi);
            qsizetype n=0;bool changed=false;
            auto visible=[&](auto c){return c.hasSelection()&&qMax(c.anchor,c.pos)>=lo&&qMin(c.anchor,c.pos)<=hi;};
            for(qsizetype i=first;i<last;++i){const auto c=extra.at(i);if(!visible(c))continue;
                if(n>=previous.size()||previous[n].cursor.anchor()!=c.anchor||previous[n].cursor.position()!=c.pos||previous[n].format.background()!=palette().highlight())changed=true;
                ++n;
            }
            if(changed||n!=previous.size()){
                QList<QTextEdit::ExtraSelection> selections;selections.reserve(n);QTextCharFormat format;format.setBackground(palette().highlight());
                for(qsizetype i=first;i<last;++i){const auto c=extra.at(i);if(!visible(c))continue;
                    QTextEdit::ExtraSelection s;s.cursor=cursor(c);s.format=format;selections.append(s);
                }
                setExtraSelections(selections);
            }
        }else if(!previous.isEmpty())setExtraSelections({});
        if(repaint)viewport()->update();
    }
    void addNext() {
        auto c = textCursor();
        if (!c.hasSelection()) {
            c.select(QTextCursor::WordUnderCursor);
            setTextCursor(c);
            return; // The first Ctrl+D selects only the current word.
        }
        applyRanges(command("next"));
    }
    QList<Selection> matches(const Search &re) {
        auto result = searchCurrent(re, Search::All);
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
        // setTextCursor may synchronously scroll before paintCursors().
        refreshExtraOrder();
        setTextCursor(cursor(first));
        paintCursors(true,false);
    }
    void undo() { jumpHistory(-2); }
    void redo() { jumpHistory(-3); }
    void markSaved() {
        history_saved(history);notifyHistory();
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
    // Plain text remains interoperable; only our explicit whole-line copy
    // carries this private hint. A generic clipboard ending in LF is NOT
    // inferred to be linewise.
    static constexpr const char *linewiseMime = "application/x-myted-linewise-v1";
    void pasteMime(const QMimeData *data) {
        if(!data || !data->hasText() || isReadOnly())return;
        const QString text=data->text();
        const bool linewise=data->hasFormat(linewiseMime) && data->data(linewiseMime)=="1" && text.endsWith('\n') &&
            !textCursor().hasSelection() &&
            std::none_of(extra.cbegin(),extra.cend(),[](auto c){return c.hasSelection();});
        if(linewise){
            auto positions=cursorState();
            // Logical document blocks, not visual wrapped rows. Keep the
            // pre-paste cursor state for undo and dedup duplicate targets in
            // the existing Rust planner.
            for(qsizetype i=0;i<positions.size();i+=2){
                const int start=document()->findBlock(positions[i+1]).position();
                positions[i]=positions[i+1]=start;
            }
            insertAll(text,!extra.isEmpty(),true,&positions);
        }else insertAll(text,!extra.isEmpty());
    }
    void pasteAll() { pasteMime(QApplication::clipboard()->mimeData()); }
    std::unique_ptr<QMimeData> clipboardData(bool cut) {
        auto result=command("clipboard");
        if(result.isEmpty())return {};
        auto data=std::make_unique<QMimeData>();
        data->setText(result["text"].toString());
        if(result["linewise"].toBool())data->setData(linewiseMime,"1");
        if(cut&&!isReadOnly()){
            QVarLengthArray<int,16> targets;
            for(const auto value:result["ranges"].toArray()){
                const auto pair=value.toArray();
                targets.append(pair[0].toInt());targets.append(pair[1].toInt());
            }
            if(!targets.isEmpty())insertAll("",false,false,&targets);
        }
        return data;
    }
    void copySelection(bool cut) {
        if(auto data=clipboardData(cut))QApplication::clipboard()->setMimeData(data.release());
    }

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
    void insertAll(const QString &value, bool paste = false, bool linewise = false,
                   const QVarLengthArray<int,16> *targets = nullptr, bool smartNewline = false) {
        if (isReadOnly())
            return;
        auto positions = cursorState();
        const auto &edits=targets?*targets:positions;
        PlanView plan{};
        std::unique_ptr<void, decltype(&edit_free)> owner(smartNewline ? edit_prepare_newline(history, edits.constData(), edits.size() / 2, &plan) :
                                                        edit_prepare(history, edits.constData(),
                                                                       edits.size() / 2, value.utf16(),
                                                                       value.size(), paste, linewise, &plan),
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
        // An in-progress edit plan may scroll while its primary cursor is
        // being applied. Use the order-independent path until complete.
        extraOrdered_=false;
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
    // Only physical text keys enter this path. Paste, IME and completion
    // continue using the ordinary insertion machinery without auto-pairing.
    struct DelimiterEdit {
        enum Kind { Literal, Pair, Wrap, Skip, Erase };
        Selection range{0,0};
        int order=0;
        Kind kind=Literal;
        int start() const { return qMin(range.anchor,range.pos); }
        int end() const { return qMax(range.anchor,range.pos); }
    };
    static QChar delimiterMate(QChar ch) {
        switch(ch.unicode()) {
        case '(': return QChar(')');
        case '[': return QChar(']');
        case '{': return QChar('}');
        case '"': case '\'': return ch;
        default: return {};
        }
    }
    static bool quoteDelimiter(QChar ch) { return ch==QChar('"')||ch==QChar('\''); }
    static bool closingDelimiter(QChar ch) {
        return ch==QChar(')')||ch==QChar(']')||ch==QChar('}')||quoteDelimiter(ch);
    }
    QChar delimiterCharAt(int p) const {
        return p>=0&&p<document()->characterCount()-1 ? document()->characterAt(p) : QChar();
    }
    bool escapedDelimiterAt(int p) const {
        bool escaped=false;
        while(p>0&&delimiterCharAt(p-1)==QChar('\\')){escaped=!escaped;--p;}
        return escaped;
    }
    static bool wordDelimiterNeighbor(QChar ch) {
        return ch.isLetterOrNumber()||ch.isMark()||ch.isSurrogate()||ch==QChar('_');
    }
    static bool canCloseBefore(QChar ch) {
        return ch.isNull()||ch.isSpace()||closingDelimiter(ch)||
               ch==QChar(',')||ch==QChar(';')||ch==QChar(':')||ch==QChar('.');
    }
    // Match ordinary insertAll overlap semantics, retaining the primary
    // cursor (and otherwise the earliest admitted cursor) and its direction.
    static void normalizeDelimiterRanges(QList<DelimiterEdit> &edits) {
        std::sort(edits.begin(),edits.end(),[](const auto &a,const auto &b){
            if(a.start()!=b.start())return a.start()<b.start();
            if(a.end()!=b.end())return a.end()<b.end();
            return a.order<b.order;
        });
        qsizetype n=0;
        for(qsizetype i=0;i<edits.size();++i){
            const auto next=edits[i];
            if(n&&(next.start()<edits[n-1].end()||next.start()==edits[n-1].start())){
                auto &prev=edits[n-1];const int lo=prev.start(),hi=qMax(prev.end(),next.end());
                const auto owner=prev.order<next.order?prev:next;
                prev.order=owner.order;
                prev.range=owner.range.anchor>owner.range.pos?Selection{hi,lo}:Selection{lo,hi};
            }else edits[n++]=next;
        }
        edits.resize(n);
    }
    bool applyDelimiterEdits(QList<DelimiterEdit> edits,QChar typed,QChar mate) {
        if(edits.isEmpty()||isReadOnly())return false;
        QList<Selection> finalRanges;
        finalRanges.reserve(edits.size());
        qint64 delta=0;
        bool changes=false;
        for(qsizetype i=0;i<edits.size();++i){
            const auto &e=edits[i];const qint64 lo=qint64(e.start())+delta;
            qint64 a=lo,b=lo;
            switch(e.kind){
            case DelimiterEdit::Wrap:
                a=lo+1;b=a+e.end()-e.start();delta+=2;
                if(e.range.anchor>e.range.pos)std::swap(a,b);
                break;
            case DelimiterEdit::Pair: a=b=lo+1;delta+=2;break;
            case DelimiterEdit::Literal: a=b=lo+1;delta+=1-qint64(e.end()-e.start());break;
            case DelimiterEdit::Skip: a=b=lo+1;break;
            case DelimiterEdit::Erase: delta-=e.end()-e.start();break;
            }
            if(a<0||b<0||a>=std::numeric_limits<int>::max()||b>=std::numeric_limits<int>::max())return false;
            finalRanges.append({int(a),int(b)});
            changes|=e.kind!=DelimiterEdit::Skip&&(e.kind!=DelimiterEdit::Erase||e.start()!=e.end());
        }
        if(qint64(document()->characterCount())+delta>std::numeric_limits<int>::max())return false;
        // Capture pre-edit cursors, group all changes into one revision,
        // and restore selection direction without copying selected contents.
        const auto original=cursorState();
        if(changes){
            history_sync(history,original.constData(),original.size()/2);
            clearCursors();
            QTextCursor c(document());c.beginEditBlock();
            for(qsizetype i=edits.size();i>0;--i){
                const auto &e=edits[i-1];
                if(e.kind==DelimiterEdit::Skip)continue;
                if(e.kind==DelimiterEdit::Wrap){
                    c.setPosition(e.end());c.insertText(QString(mate));
                    c.setPosition(e.start());c.insertText(QString(typed));
                }else{
                    c.setPosition(e.start());c.setPosition(e.end(),QTextCursor::KeepAnchor);
                    if(e.kind==DelimiterEdit::Erase){if(c.hasSelection())c.removeSelectedText();}
                    else if(e.kind==DelimiterEdit::Pair)c.insertText(QString(typed)+mate);
                    else c.insertText(QString(typed));
                }
            }
            c.endEditBlock();
        }
        // Restore admission order (the primary selection is always first).
        QList<qsizetype> order;
        order.reserve(edits.size());
        for(qsizetype i=0;i<edits.size();++i)order.append(i);
        std::sort(order.begin(),order.end(),[&](qsizetype a,qsizetype b){return edits[a].order<edits[b].order;});
        QList<Selection> restored;
        restored.reserve(order.size());
        for(auto i:order)restored.append(finalRanges[i]);
        selectMatches(std::move(restored));
        if(changes){
            const auto committed=cursorState();
            history_sync(history,committed.constData(),committed.size()/2);
        }
        return true;
    }
    QList<DelimiterEdit> delimiterRanges() const {
        QList<DelimiterEdit> ranges;
        ranges.reserve(extra.size()+1);
        ranges.append({Selection(textCursor()),0});
        for(qsizetype i=0;i<extra.size();++i)ranges.append({extra[i],int(i+1)});
        return ranges;
    }
    bool typeDelimiter(QChar ch) {
        const QChar mate=delimiterMate(ch);
        if(mate.isNull()&&!closingDelimiter(ch))return false;
        if(isReadOnly())return true;
        auto edits=delimiterRanges();
        normalizeDelimiterRanges(edits);
        bool special=false;
        for(auto &e:edits){
            if(e.start()!=e.end()){
                if(!mate.isNull())e.kind=DelimiterEdit::Wrap;
            }else{
                const int p=e.start();const QChar prev=delimiterCharAt(p-1),next=delimiterCharAt(p);
                const bool escaped=quoteDelimiter(ch)&&escapedDelimiterAt(p);
                const bool inWordQuote=quoteDelimiter(ch)&&wordDelimiterNeighbor(prev)&&
                                       wordDelimiterNeighbor(delimiterCharAt(p+1));
                if(!escaped&&!inWordQuote&&closingDelimiter(ch)&&next==ch)e.kind=DelimiterEdit::Skip;
                else if(!mate.isNull()&&!escaped&&canCloseBefore(next)&&
                        (!quoteDelimiter(ch)||!wordDelimiterNeighbor(prev)))
                    e.kind=DelimiterEdit::Pair;
            }
            special|=e.kind!=DelimiterEdit::Literal;
        }
        return special&&applyDelimiterEdits(std::move(edits),ch,mate);
    }
    bool emptyDelimiterPair(Selection range) const {
        if(range.hasSelection())return false;
        const int p=range.pos;
        const QChar open=delimiterCharAt(p-1),mate=delimiterMate(open);
        // Adjacent non-ASCII scalars may participate in a grapheme even
        // when they are not marks (Prepend, ZWJ, variation selectors, etc.).
        // Only widen deletion when both outside neighbors are ASCII or
        // document/paragraph boundaries; otherwise the Rust grapheme
        // planner below owns the ordinary Backspace without a second plan.
        const auto boundary=[](QChar c){return c.unicode()<128||c==QChar::ParagraphSeparator;};
        return !mate.isNull()&&delimiterCharAt(p)==mate&&
            (!quoteDelimiter(open)||!escapedDelimiterAt(p-1))&&
            boundary(delimiterCharAt(p-2))&&boundary(delimiterCharAt(p+1));
    }
    bool eraseDelimiterPair() {
        if(isReadOnly())return true;
        // Ordinary Backspace avoids both allocating another plan and
        // running its Rust grapheme/command planner twice.
        if(!emptyDelimiterPair(textCursor())&&std::none_of(extra.cbegin(),extra.cend(),
            [this](const Selection &range){return emptyDelimiterPair(range);}))return false;
        auto edits=delimiterRanges();
        for(auto &e:edits)if(emptyDelimiterPair(e.range)){
            const int p=e.start();
            e.range={p-1,p+1};e.kind=DelimiterEdit::Erase;
        }
        // Preserve the existing Rust grapheme policy at every non-paired
        // cursor in a mixed operation, and never split a selected range.
        const auto ordinary=command("backspace")["ranges"].toArray();
        if(ordinary.size()!=edits.size())return false;
        for(qsizetype i=0;i<edits.size();++i){
            auto &e=edits[i];
            if(e.kind!=DelimiterEdit::Erase){
                const auto pair=ordinary[i].toArray();e.range={pair[0].toInt(),pair[1].toInt()};
                e.kind=DelimiterEdit::Erase;
            }
        }
        normalizeDelimiterRanges(edits);
        return applyDelimiterEdits(std::move(edits),{},{});
    }
    void deleteAll(bool backwards, bool word) {
        if (isReadOnly())
            return;
        auto plan =
            command(word ? (backwards ? "eraseLeft" : "eraseRight") : (backwards ? "backspace" : "delete"));
        if (plan.isEmpty())
            return;
        const auto ranges=plan["ranges"].toArray();
        QVarLengthArray<int,16> targets;
        targets.reserve(2*ranges.size());
        for(auto value:ranges){const auto pair=value.toArray();targets.append(pair[0].toInt());targets.append(pair[1].toInt());}
        if(!targets.isEmpty())insertAll("",false,false,&targets);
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
        if(retired_)return;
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
            if(completionPopup)completionPopup->hide();
            return;
        }
        completionPopup=completer->popup();
        completionPopup->verticalScrollBar()->setObjectName("completionScrollBar");
        completionPopup->horizontalScrollBar()->setObjectName("completionScrollBar");
        auto r = cursorRect();
        r.setWidth(240);
        completer->complete(r);
    }

protected:
    void insertFromMimeData(const QMimeData *data) override {
        pasteMime(data);
    }
    void contextMenuEvent(QContextMenuEvent *e) override {
        if(retired_)return;
        const QPointer<Editor> self(this);
        const QPointer<QMenu> menu(new QMenu(this));menu->setObjectName("editorContextMenu");contextMenu=menu;
        auto item=[&](const char *icon,const QString &text,QKeySequence shortcut,bool enabled,auto fn){
            auto *action=menu->addAction(QIcon::fromTheme(icon),text);
            action->setShortcut(shortcut);action->setShortcutVisibleInContextMenu(true);action->setEnabled(enabled);
            connect(action,&QAction::triggered,this,[this,fn]{if(!retired_)fn();});
            return action;
        };
        const bool editable=!isReadOnly(), selected=textCursor().hasSelection()||
            std::any_of(extra.cbegin(),extra.cend(),[](auto c){return c.hasSelection();});
        const unsigned historyActions=history_actions(history);
        item("edit-undo","Undo",QKeySequence::Undo,editable&&(historyActions&1),[this]{undo();});
        item("edit-redo","Redo",QKeySequence::Redo,editable&&(historyActions&2),[this]{redo();})->setShortcuts(historyRedoKeys());
        menu->addSeparator();
        item("edit-cut","Cut",QKeySequence::Cut,editable&&(selected||!document()->isEmpty()),[this]{copySelection(true);});
        item("edit-copy","Copy",QKeySequence::Copy,selected||!document()->isEmpty(),[this]{copySelection(false);});
        item("edit-paste","Paste",QKeySequence::Paste,editable&&canPaste(),[this]{pasteAll();});
        item("edit-delete","Delete",QKeySequence::Delete,editable&&selected,[this]{deleteAll(false,false);});
        menu->addSeparator();
        item("edit-select-all","Select all",QKeySequence::SelectAll,!document()->isEmpty(),[this]{clearCursors();selectAll();});
        e->accept();menu->exec(e->globalPos());
        if(self&&self->contextMenu==menu)self->contextMenu.clear();
        if(menu)menu->deleteLater();
    }
    void wheelEvent(QWheelEvent *e) override {
        if(e->modifiers()&Qt::ControlModifier){QPlainTextEdit::wheelEvent(e);return;}
        auto *bar=verticalScrollBar();
        const auto pixel=e->pixelDelta(),angle=e->angleDelta();
        // Native pixelDelta is already in device-independent pixels, including
        // platform-delivered momentum. Never animate it a second time.
        const bool byPixel=!pixel.isNull();
        const qreal dy=byPixel?pixel.y():qreal(angle.y())*fontMetrics().lineSpacing()*QApplication::wheelScrollLines()/120.;
        // Shift+wheel owns horizontal overflow even at a mapped page's
        // vertical boundary; do not turn that gesture into a page change.
        if(pixelScroll&&(e->modifiers()&Qt::ShiftModifier)&&horizontalScrollBar()->maximum()>0){
            auto *h=horizontalScrollBar();h->setValue(h->value()-qRound(byPixel?(pixel.x()!=0?pixel.x():pixel.y()):qreal(angle.x()!=0?angle.x():angle.y())*h->singleStep()/120.));e->accept();return;
        }
        if(pageScroll&&dy!=0&&((dy<0&&bar->value()==bar->maximum())||(dy>0&&bar->value()==bar->minimum()&&clippedRows().first==0))){
            pageScroll(dy<0);e->accept();return;
        }
        if(pixelScroll&&dy!=0){
            pixelScroll(-dy);e->accept();
            if(pixel.x()!=0||angle.x()!=0){auto *h=horizontalScrollBar();h->setValue(h->value()-(byPixel?pixel.x():angle.x()*h->singleStep()/120));}
            return;
        }
        if(pixelScroll&&e->phase()!=Qt::NoScrollPhase&&pixel.isNull()&&angle.isNull()){e->accept();return;}
        QPlainTextEdit::wheelEvent(e);
    }
    void dragEnterEvent(QDragEnterEvent *e) override {
        if(retired_){e->ignore();return;}
        if(ted_file_drop::hasUriList(e->mimeData())){
            ted_file_drop::finish(*e,fileDrop&&!ted_file_drop::paths(*e,true).isEmpty());
            return;
        }
        QPlainTextEdit::dragEnterEvent(e);
    }
    void dragMoveEvent(QDragMoveEvent *e) override {
        if(retired_){e->ignore();return;}
        if(ted_file_drop::hasUriList(e->mimeData())){
            // No file stat on every pointer motion. Revalidate on drop.
            ted_file_drop::finish(*e,fileDrop&&!ted_file_drop::paths(*e,false).isEmpty());
            return;
        }
        QPlainTextEdit::dragMoveEvent(e);
    }
    void dropEvent(QDropEvent *e) override {
        if(retired_){e->ignore();return;}
        if(ted_file_drop::hasUriList(e->mimeData())){
            const auto paths=ted_file_drop::paths(*e,true);
            // The callback may open a modal error and retire this editor.
            // Hold its own copy and do not touch the originating editor
            // after invoking it.
            const auto open=fileDrop;
            ted_file_drop::finish(*e,open&&!paths.isEmpty()&&open(paths));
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
        const auto clip=clippedRows();
        if((e->buttons()&Qt::LeftButton)&&viewportClip&&(e->position().y()<clip.first||e->position().y()>=clip.second)){
            const qreal y=e->position().y()<clip.first?qMin(-1.,e->position().y()):qMax(qreal(viewport()->height()+1),e->position().y());
            QMouseEvent mapped(e->type(),QPointF(e->position().x(),y),e->scenePosition(),e->globalPosition(),e->button(),e->buttons(),e->modifiers(),e->pointingDevice());
            QPlainTextEdit::mouseMoveEvent(&mapped);return;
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
        if(retired_){e->accept();return;}
        if (!extra.isEmpty() && !e->commitString().isEmpty() && e->replacementLength() == 0 &&
            e->replacementStart() == 0) {
            insertAll(e->commitString());
            e->accept();
            return;
        }
        QPlainTextEdit::inputMethodEvent(e);
    }
    // Physical Delete may carry DEL (U+007f) in its native text.
    // Validate the entire UTF-16 payload, not just the first code unit.
    // Format/combining characters and valid surrogate pairs are legitimate.
    static bool physicalKeyText(const QString &text) {
        if(text.isEmpty()||!text.isValidUtf16())return false;
        for(QChar ch:text){const auto u=ch.unicode();if(u<0x20||(u>=0x7f&&u<=0x9f))return false;}
        return true;
    }
    void keyPressEvent(QKeyEvent *e) override {
        if(retired_){e->accept();return;}
        if (e->matches(QKeySequence::Undo) || (e->modifiers() == Qt::ControlModifier && e->key() == Qt::Key_Z)) {
            e->accept();undo();
            return;
        }
        if (historyRedoKey(e)) {
            e->accept();redo();
            return;
        }
        const auto mods=e->modifiers();
        const int k=e->key();
        // Main Edit/Selection menu actions use a local shortcut context;
        // dispatch their chords here, where an Editor actually owns focus.
        if(e->matches(QKeySequence::SelectAll)){e->accept();clearCursors();selectAll();return;}
        if(mods==Qt::ControlModifier){
            if(k==Qt::Key_D){e->accept();addNext();return;}
            if(k==Qt::Key_L){e->accept();selectLine();return;}
            if(k==Qt::Key_BracketRight||k==Qt::Key_BracketLeft){e->accept();lineCommand(k==Qt::Key_BracketRight?"indent":"unindent");return;}
        }
        if(mods==(Qt::ControlModifier|Qt::ShiftModifier)){
            if(k==Qt::Key_L){e->accept();splitLines();return;}
            if(k==Qt::Key_D){e->accept();duplicate();return;}
            if(k==Qt::Key_Up||k==Qt::Key_Down||k==Qt::Key_K){e->accept();lineCommand(k==Qt::Key_Up?"moveUp":k==Qt::Key_Down?"moveDown":"deleteLine");return;}
        }
        if(mods==(Qt::ControlModifier|Qt::AltModifier)&&(k==Qt::Key_Up||k==Qt::Key_Down)){e->accept();addVertical(k==Qt::Key_Down);return;}
        if(mods==Qt::AltModifier&&k==Qt::Key_F3){e->accept();selectOccurrences();return;}
        if (completionPopup && completionPopup->isVisible() && (e->key() == Qt::Key_Return || e->key() == Qt::Key_Enter ||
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
            copySelection(e->matches(QKeySequence::Cut) && !isReadOnly());
            return;
        }
        if (e->matches(QKeySequence::Paste)) {
            pasteAll();
            return;
        }
        // Return/Enter from the keypad carries only an extra KeypadModifier.
        // Keep popup/IME/paste and intentional other modifiers unchanged.
        if ((k==Qt::Key_Return||k==Qt::Key_Enter) && !(mods & ~(Qt::ShiftModifier|Qt::KeypadModifier))) {
            insertAll("\n", false, false, nullptr, true);e->accept();return;
        }
        // Editing keys take precedence over the translated text payload.
        // Platform Cut/Paste shortcuts above keep their normal precedence.
        const bool ctrl=mods & Qt::ControlModifier;
        if((k==Qt::Key_Backspace||k==Qt::Key_Delete)&&
           !(mods&~(Qt::ControlModifier|Qt::ShiftModifier|Qt::KeypadModifier))){
            if(k==Qt::Key_Backspace&&!ctrl&&eraseDelimiterPair()){e->accept();return;}
            deleteAll(k==Qt::Key_Backspace,ctrl);e->accept();return;
        }
        if (!(mods & ~(Qt::ShiftModifier|Qt::KeypadModifier))) {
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
            if (physicalKeyText(e->text())) {
                if(e->text().size()==1&&typeDelimiter(e->text().front())){e->accept();return;}
                insertAll(e->text());e->accept();return;
            }
        }
        // Do not hand malformed text to Qt's fallback insertion path.
        // Preserve non-text special keys and their native navigation.
        if(!e->text().isEmpty()&&!physicalKeyText(e->text())&&
           (k<Qt::Key_Escape||k==Qt::Key_unknown)&&
           (!(mods&~(Qt::ShiftModifier|Qt::KeypadModifier))||mods.testFlag(Qt::GroupSwitchModifier))){
            e->accept();return;
        }
        if (!(mods & ~(Qt::ControlModifier | Qt::ShiftModifier))) {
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
                const auto clip=clippedRows();
                int lines = qMax(1, (clip.second-clip.first) / fontMetrics().height());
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
            if (physicalKeyText(e->text()) && mods.testFlag(Qt::GroupSwitchModifier)) {
                insertAll(e->text());
                return;
            }
            e->ignore();
            return;
        }
        QPlainTextEdit::keyPressEvent(e);
    }
};

// Native editor stays a real QWidget so text/cursor/IME events, accessibility
// and backingstore remain Qt-owned. A clipping parent moves the child by only
// the residual pixel offset; Qt lays out ordinary visual lines lazily. The
// proxy scroll position uses subline ticks rather than estimating document
// pixel height or laying out all wrapped lines.
class EditorScrollHost final : public QWidget {
    Editor *editor;
    QWidget *clip;
    QScrollBar *vertical,*horizontal;
    QScrollBar *lines,*columns;
    int units=64,overscan=0,step=1;
    qreal phase=0;
    bool applying=false,layingOut=false;
    int ticks(int line)const{return line*units;}
    int phaseTicks()const{return qBound(0,qRound(phase*units/qMax(1,step)),units-1);}
    void updateProxy(){
        QSignalBlocker guard(vertical);
        const int max=lines->maximum();
        units=qMax(1,qMin(64,std::numeric_limits<int>::max()/qMax(1,max)));
        vertical->setRange(0,ticks(max));
        vertical->setSingleStep(units);
        const qint64 visible=qMax(1,clip->height()/qMax(1,editor->fontMetrics().lineSpacing()));
        vertical->setPageStep(int(qMin(qint64(std::numeric_limits<int>::max()),visible*units)));
        if(!vertical->isSliderDown())vertical->setValue(ticks(lines->value())+phaseTicks());
    }
    void setOffset(qreal px){
        phase=qBound(0.,px,std::nextafter(qreal(step),0.));
        int shift=qRound(phase);
        const int need=qMax(editor->fontMetrics().lineSpacing()*2,step+1);
        if(overscan!=need&& (overscan<need||overscan>need*2)){overscan=need;editor->resize(clip->width(),clip->height()+overscan);}
        if(editor->y()!=-shift){
            editor->move(0,-shift);
            if(editor->hasFocus())QGuiApplication::inputMethod()->update(Qt::ImCursorRectangle|Qt::ImAnchorRectangle);
        }
    }
    void selectLine(int line){
        lines->setValue(qBound(0,line,lines->maximum()));
        // QPlainTextEdit may discover wrapped lines as the viewport lays out.
        step=editor->currentLineStep();
    }
    void fromProxy(int value){
        if(applying||editor->retired())return;
        QScopedValueRollback<bool> guard(applying,true);
        const int line=value/units,remainder=value%units;
        selectLine(line);
        setOffset(lines->value()==lines->maximum()?0.:qreal(remainder)*step/units);
        updateProxy();
    }
    void fromNative(){
        if(applying||editor->retired())return;
        QScopedValueRollback<bool> guard(applying,true);
        step=editor->currentLineStep();
        setOffset(0);
        updateProxy();
    }
    void layoutHost(){
        if(layingOut)return;
        QScopedValueRollback<bool> guard(layingOut,true);
        QScopedValueRollback<bool> sync(applying,true);
        // A fixed native-style vertical bar avoids width oscillation while Qt
        // discovers wrapped content. Horizontal bar only when it has a range.
        const int w=vertical->sizeHint().width(), h=columns->maximum()>0?horizontal->sizeHint().height():0;
        clip->setGeometry(0,0,qMax(0,width()-w),qMax(0,height()-h));
        vertical->setGeometry(clip->width(),0,w,clip->height());
        horizontal->setGeometry(0,clip->height(),clip->width(),h);
        horizontal->setVisible(h>0);
        if(overscan<qMax(2,editor->fontMetrics().lineSpacing()*2))overscan=qMax(2,editor->fontMetrics().lineSpacing()*2);
        editor->setGeometry(0,-qRound(phase),clip->width(),clip->height()+overscan);
        step=editor->currentLineStep();setOffset(phase);
        updateProxy();
    }
    void revealCursor(){
        if(applying||editor->retired()||!isVisible())return;
        const auto cursor=editor->cursorRect();
        const int top=qRound(phase),bottom=top+clip->height();
        if(cursor.top()<top&&cursor.bottom()>=0){
            QScopedValueRollback<bool> guard(applying,true);setOffset(qMin(phase,qreal(qMax(0,cursor.top()))));updateProxy();
        }else if(cursor.bottom()>=bottom&&cursor.top()<editor->viewport()->height()){
            // Preserve exact existing Qt cursor behavior for offscreen jumps;
            // only correct the one extra overscan line the host clips.
            scrollPixels(cursor.bottom()-bottom+2);
        }
    }
public:
    explicit EditorScrollHost(Editor *e):editor(e),clip(new QWidget(this)),
        vertical(new QScrollBar(Qt::Vertical,this)),horizontal(new QScrollBar(Qt::Horizontal,this)),
        lines(e->verticalScrollBar()),columns(e->horizontalScrollBar()){
        setFocusProxy(editor);clip->setAutoFillBackground(true);editor->setParent(clip);
        editor->setVerticalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
        editor->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
        vertical->setObjectName("pixelVerticalScrollBar");
        horizontal->setObjectName("pixelHorizontalScrollBar");
        editor->scrollHost=this;editor->displayVertical=vertical;editor->displayHorizontal=horizontal;
        editor->pixelScroll=[this](qreal px){scrollPixels(px);};
        editor->viewportClip=[this]{const int y=qRound(phase);return QPair<int,int>{y,y+clip->height()};};
        editor->revealClippedCursor=[this]{revealCursor();};
        coalesceScrollBar(vertical,this,[this]{return !editor->retired();});
        coalesceScrollBar(horizontal,this,[this]{return !editor->retired();});
        connect(vertical,&QScrollBar::valueChanged,this,[this](int value){fromProxy(value);});
        connect(lines,&QScrollBar::valueChanged,this,[this]{fromNative();});
        connect(lines,&QScrollBar::rangeChanged,this,[this]{if(!applying)updateProxy();});
        connect(horizontal,&QScrollBar::valueChanged,columns,&QScrollBar::setValue);
        connect(columns,&QScrollBar::valueChanged,this,[this](int value){if(!horizontal->isSliderDown()){QSignalBlocker block(horizontal);horizontal->setValue(value);}});
        connect(columns,&QScrollBar::rangeChanged,this,[this](int min,int max){
            QSignalBlocker block(horizontal);horizontal->setRange(min,max);horizontal->setSingleStep(columns->singleStep());
            horizontal->setPageStep(columns->pageStep());
            if(layingOut)QMetaObject::invokeMethod(this,[this]{if(!editor->retired())layoutHost();},Qt::QueuedConnection);else layoutHost();
        });
        editor->installEventFilter(this);
        layoutHost();
    }
    void scrollPixels(qreal delta){
        if(applying||editor->retired()||!qIsFinite(delta)||delta==0)return;
        QScopedValueRollback<bool> guard(applying,true);
        qreal next=phase+delta;
        // Typical pixel or wheel event crosses only a handful of visual
        // lines. Bound pathological injected deltas without walking a document.
        if(qAbs(next)>qreal(qMax(1,step))*128){
            qreal jump=qBound(qreal(-lines->value()),next/qMax(1,step),qreal(lines->maximum()-lines->value()));
            selectLine(lines->value()+int(jump));next=0;
        }
        while(next>=step&&lines->value()<lines->maximum()){
            next-=step;int old=lines->value();selectLine(old+1);if(lines->value()==old){next=0;break;}
        }
        while(next<0&&lines->value()>0){
            int old=lines->value();selectLine(old-1);if(lines->value()==old){next=0;break;}next+=step;
        }
        if(lines->value()==lines->maximum())next=0;
        setOffset(next);updateProxy();
    }
protected:
    void resizeEvent(QResizeEvent *event) override {QWidget::resizeEvent(event);layoutHost();}
    bool eventFilter(QObject *object,QEvent *event) override {
        if(object==editor&&(event->type()==QEvent::FontChange||event->type()==QEvent::StyleChange)){
            // Qt relayouts text in the same event turn; update after that
            // without scheduling an idle periodic timer.
            QMetaObject::invokeMethod(this,[this]{if(!editor->retired())layoutHost();},Qt::QueuedConnection);
        }
        return QWidget::eventFilter(object,event);
    }
};
