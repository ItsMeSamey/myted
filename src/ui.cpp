#include "editor.hpp"
#include "sharp_style.hpp"
#include "surface_palette.hpp"
#include "icon_theme.hpp"
#include <optional>
#include <QToolTip>
#include <QDialogButtonBox>
#include <QTreeWidget>
#include <QHeaderView>

// Qt tooltips use a separate inactive palette, which some platform themes
// leave at the default pale-yellow fallback even on a dark desktop.
static void refreshTooltipPalette(const QPalette &native){
    auto next=QToolTip::palette();
    for(auto group:{QPalette::Active,QPalette::Inactive,QPalette::Disabled}){
        next.setColor(group,QPalette::ToolTipBase,TedSurface::color(native,group,TedSurface::Region::Chrome));
        next.setColor(group,QPalette::ToolTipText,native.color(group,QPalette::WindowText));
    }
    if(next!=QToolTip::palette())QToolTip::setPalette(next);
}

class MenuBar : public QMenuBar {
protected:
    void mousePressEvent(QMouseEvent *e) override {
        if (e->button() == Qt::LeftButton && !actionAt(e->position().toPoint())) {
            if (window()->windowHandle())
                window()->windowHandle()->startSystemMove();
            return;
        }
        QMenuBar::mousePressEvent(e);
    }
    void mouseDoubleClickEvent(QMouseEvent *e) override {
        if (!actionAt(e->position().toPoint())) {
            if (window()->isMaximized())
                window()->showNormal();
            else
                window()->showMaximized();
        } else
            QMenuBar::mouseDoubleClickEvent(e);
    }
};
// Greedy wrapping for the finite search controls. Widget identity, tab
// order and native size hints remain unchanged; resizing never reparents or
// recreates controls. A line edit expands into its row's unused width.
class SearchFlow final : public QLayout {
    QList<QLayoutItem*> items;
    int preferredWidth(QLayoutItem *item) const {
        const int minimum=item->minimumSize().width();
        if(qobject_cast<QLineEdit*>(item->widget()))return qMax(minimum,80);
        return qMax(minimum,item->sizeHint().width());
    }
    int arrange(const QRect &rect,bool place) const {
        const QMargins m=contentsMargins();
        const int available=qMax(0,rect.width()-m.left()-m.right());
        int y=rect.y()+m.top(),first=0;
        bool rows=false;
        while(first<items.size()){
            if(items[first]->isEmpty()){++first;continue;}
            int end=first,used=0,height=0,stretch=-1;
            for(;end<items.size();++end){
                auto *item=items[end];if(item->isEmpty())continue;
                const int width=preferredWidth(item);
                const int gap=used?spacing():0;
                if(used && used+gap+width>available)break;
                used+=gap+width;
                height=qMax(height,qMax(item->minimumSize().height(),item->sizeHint().height()));
                if(qobject_cast<QLineEdit*>(item->widget()))stretch=end;
            }
            if(rows)y+=spacing();
            if(place){
                int x=rect.x()+m.left();
                const int extra=qMax(0,available-used);
                for(int i=first;i<end;++i){
                    auto *item=items[i];if(item->isEmpty())continue;
                    const int w=qMin(available,preferredWidth(item)+(i==stretch?extra:0));
                    const int h=qMin(height,qMax(item->minimumSize().height(),item->sizeHint().height()));
                    const QRect geometry(x,y+(height-h)/2,w,h);
                    const auto direction=parentWidget()?parentWidget()->layoutDirection():Qt::LeftToRight;
                    item->setGeometry(QStyle::visualRect(direction,rect,geometry));x+=w+spacing();
                }
            }
            y+=height;rows=true;first=end;
        }
        return y-rect.y()+m.bottom();
    }
public:
    explicit SearchFlow(QWidget *parent=nullptr):QLayout(parent){setContentsMargins(0,0,0,0);setSpacing(4);}
    ~SearchFlow()override{while(auto *item=takeAt(0))delete item;}
    void addItem(QLayoutItem *item)override{items.append(item);invalidate();}
    int count()const override{return items.size();}
    QLayoutItem *itemAt(int i)const override{return items.value(i);}
    QLayoutItem *takeAt(int i)override{return i>=0&&i<items.size()?items.takeAt(i):nullptr;}
    Qt::Orientations expandingDirections()const override{return Qt::Horizontal;}
    bool hasHeightForWidth()const override{return true;}
    int heightForWidth(int width)const override{return arrange(QRect(0,0,width,0),false);}
    QSize minimumSize()const override{
        QSize size(0,0);
        for(auto *item:items)if(!item->isEmpty())size=size.expandedTo(item->minimumSize());
        const auto m=contentsMargins();return size+QSize(m.left()+m.right(),m.top()+m.bottom());
    }
    QSize sizeHint()const override{
        QSize size(0,0);int count=0;
        for(auto *item:items)if(!item->isEmpty()){
            size.rwidth()+=preferredWidth(item)+(count++?spacing():0);
            size.rheight()=qMax(size.height(),qMax(item->minimumSize().height(),item->sizeHint().height()));
        }
        const auto m=contentsMargins();return size+QSize(m.left()+m.right(),m.top()+m.bottom());
    }
    void setGeometry(const QRect &rect)override{QLayout::setGeometry(rect);arrange(rect,true);}
};
// A scratch rename field belongs to its original Editor, even though Qt
// parents the overlay to the tab bar. QPointer prevents address-reuse ABA.
class ScratchRename final : public QLineEdit {
    QPointer<Editor> owner;
public:
    ScratchRename(Editor *editor,const QString &text,QWidget *parent)
        :QLineEdit(text,parent),owner(editor){}
    bool retired() const{return !owner||!owner->ownsRenameField(this);}
};
class Window : public QMainWindow {
    friend class QtChecks;
    QStackedWidget *stack = new QStackedWidget;
    struct Doc {
        Editor *editor;
        QString path;
        QString name;
        QString encoding;
        QString newline;
        qint64 largeSize = 0, offset = 0, pageEnd = 0;
    };
    QList<Doc> docs;
    QTabBar *tabs = new QTabBar;
    bool altPressed = false;
    bool menuVisible = false;
    QString lastFind;
    bool lastRegex = false, lastCase = false, lastWhole = false;
    Preferences prefs{};
    QWidget *controls = nullptr;
    QToolButton *minimizeButton=nullptr,*maximizeButton=nullptr,*closeWindowButton=nullptr,*newBufferButton=nullptr;
    QAction *titleAction = nullptr;
    QAction *numbersAction = nullptr;
    QAction *pageEditAction=nullptr,*pageNextAction=nullptr,*pagePreviousAction=nullptr,*pageOffsetAction=nullptr;
    QLabel *notice = new QLabel(this);
    QTimer noticeTimer;
    void layoutNotice() {
        const int margin=qMin(12,qMax(0,width()/4));
        const int available=qMax(1,width()-2*margin);
        notice->setMaximumWidth(qMin(available,480));
        notice->adjustSize();
        const int y=qBound(0,stack->mapTo(this,QPoint(0,8)).y(),
                          qMax(0,height()-notice->height()));
        notice->move(qMax(0,width()-notice->width()-margin),y);
    }
    void notify(QString text, int duration = 6000) {
        notice->setText(text);
        noticeTimer.start(duration);
        QTimer::singleShot(0, this, [this] {
            layoutNotice();
            notice->show();
            notice->raise();
        });
    }
    void resizeEvent(QResizeEvent *event)override {
        QMainWindow::resizeEvent(event);
        if(!notice->isHidden())layoutNotice();
    }
    void documentInfo() {
        auto &d = current();
        auto *e = d.editor;
        auto c = e->textCursor();
        auto *menu = new QMenu(this);
        menu->setObjectName("documentInfo");
        connect(menu, &QMenu::aboutToHide, menu, &QObject::deleteLater);
        auto *panel = new QWidget;
        auto *grid = new QGridLayout(panel);
        grid->setContentsMargins(14, 10, 14, 10);
        grid->setHorizontalSpacing(22);
        int row = 0;
        auto addRow = [&](QString label, QString value) {
            auto *field = new QLabel(value);
            field->setTextFormat(Qt::PlainText);
            grid->addWidget(new QLabel(label), row, 0);
            grid->addWidget(field, row++, 1, Qt::AlignRight);
        };
        addRow("Position", QString("Ln %1, Col %2")
                               .arg(c.blockNumber() + 1)
                               .arg(e->characters(c.block().position(), c.position()) + 1));
        if (!e->extra.isEmpty())
            addRow("Cursors", QString::number(e->extra.size() + 1));
        else if (c.hasSelection())
            addRow("Selected",
                   QString("%1 characters").arg(e->characters(c.selectionStart(), c.selectionEnd())));
        addRow(d.largeSize ? "Page words" : "Words", QString::number(e->wordsInBuffer()));
        addRow("Syntax", e->highlight->language);
        addRow("Encoding", d.encoding);
        addRow("Line endings", d.newline);
        if (d.largeSize)
            addRow(e->isReadOnly() ? "Read-only bytes" : "Editing bytes",
                   QString("%1–%2 / %3").arg(d.offset).arg(d.pageEnd).arg(d.largeSize));
        auto *action = new QWidgetAction(menu);
        action->setDefaultWidget(panel);
        menu->addAction(action);
        if(d.largeSize){
            menu->addSeparator();
            for(auto *page:{pageEditAction,pagePreviousAction,pageNextAction,pageOffsetAction})
                if(page)menu->addAction(page);
        }
        auto anchor = tabs->tabRect(tabs->currentIndex()).bottomLeft();
        menu->popup(tabs->mapToGlobal(anchor + QPoint(0, 1)));
    }
    QTimer timer, writePoll;
    bool restoring = false,contentPending=false;
    std::unique_ptr<void, decltype(&workspace_free)> model{workspace_new(), workspace_free};
    QJsonArray archived() const { return QJsonDocument::fromJson(take(archive_list(model.get()))).array(); }
    static constexpr int Keep = 1001;
    bool restoreDocument(const QJsonObject &o) {
        if (o["large"].toBool())
            return restoreMapped(o);
        add(o["path"].toString(), o["text"].toString(), o["name"].toString(), o["dirty"].toBool(),
            o["cursor"].toInt(), o["encoding"].toString("UTF-8"), o["newline"].toString("LF"),
            QByteArray::fromHex(o["baseline"].toString().toLatin1()));
        auto *editor = current().editor;
        editor->loadHistory(o["history"].toObject());
        editor->highlight->overrideLanguage = o["syntax"].toString();
        editor->highlight->refresh();
        return true;
    }
    bool reopenArchived(int i) {
        const auto receipt=take(archive_peek(model.get(),i));
        const auto o=QJsonDocument::fromJson(receipt).object();
        if(o.isEmpty())return false;
        const bool closed=o.contains("reopen");
        if(!(closed?openPath(o["reopen"].toString()):restoreDocument(o)))return false;
        // Do not destroy a saved archive or closed-file receipt until an
        // actual document exists. Never consume a replacement at the index.
        if(!archive_consume(model.get(),i,receipt.constData())){
            notify("Archive changed while opening; not removed again");
            return true;
        }
        if(!closed)persist();
        return true;
    }
    Doc &current() { return docs[stack->currentIndex()]; }
    void chromeButton(QToolButton *b,QStyle::StandardPixmap symbol,bool compact=false){
        if(!b)return;
        const int icon=qMax(12,qMax(b->style()->pixelMetric(QStyle::PM_SmallIconSize,nullptr,b),b->fontMetrics().height()-2));
        b->setIcon(b->style()->standardIcon(symbol,nullptr,b));b->setIconSize(QSize(icon,icon));
        b->setFixedSize(compact?QSize(icon+4,icon+4):QSize(qMax(32,icon+16),qMax(26,icon+10)));
    }
    void refreshChromeControls(){
        chromeButton(minimizeButton,QStyle::SP_TitleBarMinButton);
        chromeButton(maximizeButton,isMaximized()?QStyle::SP_TitleBarNormalButton:QStyle::SP_TitleBarMaxButton);
        chromeButton(closeWindowButton,QStyle::SP_TitleBarCloseButton);
        if(newBufferButton){
            const int h=qMax(26,newBufferButton->fontMetrics().height()+10);
            newBufferButton->setFixedSize(qMax(28,h),h);
        }
        for(int i=0;i<tabs->count();++i)if(auto*b=qobject_cast<QToolButton*>(tabs->tabButton(i,QTabBar::RightSide)))chromeButton(b,QStyle::SP_TitleBarCloseButton,true);
        tabs->update();
    }
    void updateUi() {
        if (docs.isEmpty())
            return;
        auto &d = current();
        if(pageEditAction)pageEditAction->setEnabled(d.largeSize&&d.editor->isReadOnly()&&!d.newline.isEmpty());
        if(pagePreviousAction)pagePreviousAction->setEnabled(d.largeSize&&d.offset>0);
        if(pageNextAction)pageNextAction->setEnabled(d.largeSize&&d.pageEnd<d.largeSize);
        if(pageOffsetAction)pageOffsetAction->setEnabled(d.largeSize);
        setWindowTitle(d.name + (d.editor->document()->isModified() ? " *" : "") + " - MyTed");
        for (int i = 0; i < docs.size(); ++i) {
            auto &doc = docs[i];
            tabs->setTabText(i, doc.name + (doc.editor->document()->isModified() ? "  *" : ""));
            if (!tabs->tabButton(i, QTabBar::RightSide)) {
                auto *close = new QToolButton;
                close->setToolTip("Close tab");
                close->setAccessibleName("Close tab");
                close->setAutoRaise(true);
                chromeButton(close,QStyle::SP_TitleBarCloseButton,true);
                tabs->setTabButton(i, QTabBar::RightSide, close);
                connect(close, &QToolButton::clicked, this, [this, close] {
                    for (int j = 0; j < tabs->count(); ++j)
                        if (tabs->tabButton(j, QTabBar::RightSide) == close) {
                            emit tabs->tabCloseRequested(j);
                            break;
                        }
                });
            }
            tabs->setTabToolTip(i, doc.path.isEmpty() ? doc.name : doc.path);
        }
        QSignalBlocker block(tabs);
        tabs->setCurrentIndex(stack->currentIndex());
    }
    void schedule(bool viewOnly=false) {
        if(restoring)return;
        // Navigation is recoverable metadata, not an edit. Debounce arrow
        // repeats and selection changes instead of rewriting the accumulated
        // recovery patch four times a second. Content retains the fast checkpoint.
        if(viewOnly){if(!contentPending)timer.start(1500);return;}
        const bool wasContent=contentPending;contentPending=true;
        if(!timer.isActive()||!wasContent)timer.start(250);
    }
    bool persist(bool automatic = false, int closing = -1, bool keep = false) {
        QList<EditorView> views;
        views.reserve(docs.size());
        for (auto &d : docs)
            views.append(d.editor->view());
        if (!workspace_persist(model.get(), stack->currentIndex(), views.data(), views.size(), automatic,
                               closing, keep)) {
            notify("Recovery save failed", 10000);
            return false;
        }
        timer.stop();contentPending=false;
        if (automatic)
            writePoll.start(100);
        return true;
    }
    void add(QString path = {}, QString text = {}, QString name = {}, bool dirty = false, int pos = 0,
             QString encoding = "UTF-8", QString newline = "LF", QByteArray baseline = {},
             std::unique_ptr<Editor> prepared = {}) {
        auto meta = QJsonDocument(QJsonObject{{"path", path},
                                              {"name", name},
                                              {"encoding", encoding},
                                              {"newline", newline},
                                              {"baseline", QString::fromLatin1(baseline.toHex())},
                                              {"large", encoding == "Paged UTF-8"}})
                        .toJson(QJsonDocument::Compact);
        name = object(workspace_add(model.get(), meta.constData()))["name"].toString();
        auto *e = prepared?prepared.release():new Editor;
        const QPointer<Editor> owner(e);
        e->fileDrop = [this,owner](const QStringList &paths) {
            if(!owner||owner->retired())return false;
            return openDroppedPaths(paths,owner.data());
        };
        e->highlight->path = path.isEmpty() ? name : path;
        themeEditor(e);
        e->cursorCountChanged = [this,owner] { if(owner&&!owner->retired())schedule(true); };
        e->setLineWrapMode(prefs.wrap && text.size() <= 8 * 1024 * 1024 ? QPlainTextEdit::WidgetWidth
                                                                        : QPlainTextEdit::NoWrap);
        e->setPlainText(text);
        e->document()->setModified(dirty);
        auto c = e->textCursor();
        c.setPosition(qBound(0, pos, e->document()->characterCount() - 1));
        e->setTextCursor(c);
        auto font = e->font();
        font.setPointSize(prefs.fontSize);
        e->setFont(font);
        e->showNumbers(prefs.lineNumbers);
        docs.append({e, path, name, encoding, newline});
        auto *host=new EditorScrollHost(e);
        stack->addWidget(host);
        {
            QSignalBlocker block(tabs);
            tabs->addTab(name);
        }
        stack->setCurrentWidget(host);
        e->historyChanged=[this,owner]{
            if(!owner||owner->retired()||!historyRequested()||current().editor!=owner)return;
            if(!historyExposed())historyDeferred=true;
            else if(!historyRefresh->isActive())historyRefresh->start(16);
        };
        connect(e, &QPlainTextEdit::textChanged, this, [this,owner] {
            if(!owner||owner->retired())return;
            if(searchPanel&&!searchPanel->isHidden()&&!findField->text().isEmpty()&&!docs.isEmpty()&&stack->currentIndex()>=0&&current().editor==owner)
                scheduleCount();
            schedule();
        });
        connect(e, &QPlainTextEdit::modificationChanged, this, [this,owner] {
            if(!owner||owner->retired())return;
            updateUi();
            schedule();
        });
        connect(e, &QPlainTextEdit::cursorPositionChanged, this, [this,owner] { if(owner&&!owner->retired())schedule(true); });
        e->setFocus();
        updateUi();
        schedule();
    }
    void open() { openPath(QFileDialog::getOpenFileName(this, "Open text file")); }
    static constexpr qint64 pageBytes = 256 * 1024;
    enum PageRequest : qint64 { PreviousPage = -1, NextPage = -2, SavePage = -3 };
    bool updatePage(Doc &d, qint64 request) {
        if (request != SavePage && d.editor->document()->isModified()) {
            notify("Save or discard page edits before navigating");
            return false;
        }
        auto page = d.editor->page(d.path, request);
        if (page.contains("error")) {
            notify(page["error"].toString());
            return false;
        }
        applyPage(d,page,request);
        return true;
    }
    void applyPage(Doc &d,const QJsonObject &page,qint64 request,bool textAlready=false){
        d.largeSize = page["size"].toInteger();
        d.offset = page["offset"].toInteger();
        d.pageEnd = page["end"].toInteger();
        d.newline = page["newline"].toString();
        if (request == SavePage)
            d.editor->markSaved();
        else {
            if(!textAlready)d.editor->setPlainText(page["text"].toString());
            d.editor->loadHistory(page["history"].toObject());
            d.editor->document()->setModified(false);
        }
        d.editor->setReadOnly(true);
        updateUi();
        if (request == SavePage)
            persist();
        else
            schedule();
    }
    bool loadPage(Doc &d, qint64 offset) { return updatePage(d, qMax(qint64(0), offset)); }
    void navigatePage(Doc &d, bool down) {
        if (!d.largeSize || (down ? d.pageEnd >= d.largeSize : d.offset == 0))
            return;
        if (updatePage(d, down ? NextPage : PreviousPage) && !down) {
            auto *bar = d.editor->verticalScrollBar();
            bar->setValue(bar->maximum());
        }
    }
    bool openLarge(QString path, qint64 offset = 0) {
        // The first page is the open receipt. Use the actual Pager that
        // will own the new document; do not register a blank placeholder,
        // reopen the file, or persist a rollback on a failed read.
        auto prepared=std::make_unique<Editor>();
        const auto page=prepared->page(path,qMax(qint64(0),offset));
        if(page.isEmpty()||page.contains("error")){
            notify(page["error"].toString("Unable to open initial page"));
            return false;
        }
        add(path,page["text"].toString(),QFileInfo(path).fileName(),false,0,
            "Paged UTF-8","Read-only",{},std::move(prepared));
        auto &d = current();
        auto *editor = d.editor;
        editor->setReadOnly(true);
        const QPointer<Editor> owner(editor);
        editor->pageScroll = [this, owner](bool down) {
            if(!owner||owner->retired())return;
            for (auto &doc : docs)
                if (doc.editor == owner) {
                    navigatePage(doc, down);
                    break;
                }
        };
        applyPage(d,page,qMax(qint64(0),offset),true);
        return true;
    }
    bool openPath(QString path) {
        if (path.isEmpty())
            return false;
        auto doc = object(workspace_open(model.get(), path.toUtf8().constData()));
        if (doc.contains("error")) {
            QMessageBox::warning(this, "Open", doc["error"].toString());
            return false;
        }
        if (doc.contains("focus")) {
            stack->setCurrentIndex(doc["focus"].toInt());
            updateUi();
            schedule();
            return true;
        }
        if (doc.contains("archive"))
            return reopenArchived(doc["archive"].toInt());
        if (doc["large"].toBool())
            return openLarge(doc["path"].toString());
        return !doc.isEmpty()&&restoreDocument(doc);
    }
    bool openDroppedPaths(const QStringList &paths,Editor *origin=nullptr){
        const QPointer<Editor> owner(origin);
        bool opened=false;
        for(const auto &path:paths){
            if(origin&&(!owner||owner->retired()))break;
            if(openPath(path))opened=true;
        }
        return opened;
    }
    bool saveMapped(Doc &d) { return !d.editor->document()->isModified() || updatePage(d, SavePage); }
    bool restoreMapped(const QJsonObject &o) {
        auto path = o["path"].toString();
        if (QFileInfo(path).isFile()&&openLarge(path,o["offset"].toString().toLongLong())){
            auto &d = current();
            bool same = d.editor->restorePages(o);
            d.editor->highlight->overrideLanguage = o["syntax"].toString();
            d.editor->highlight->refresh();
            if (!o["dirty"].toBool()) {
                if (same)
                    d.editor->loadHistory(o["history"].toObject());
                return true;
            }
            if (same && enablePageEdit(d)) {
                d.editor->setPlainText(o["text"].toString());
                d.editor->loadHistory(o["history"].toObject());
                d.editor->document()->setModified(true);
                return true;
            }
        }
        if (o["dirty"].toBool()){
            add({},o["text"].toString(),o["name"].toString()+" (recovered page)",true);
            return true;
        }
        return false;
    }
    bool enablePageEdit(Doc &d) {
        if (!d.largeSize)
            return false;
        if (d.newline.isEmpty()) {
            notify("Page editing requires valid UTF-8 and consistent line endings");
            return false;
        }
        d.editor->setReadOnly(false);
        updateUi();
        return true;
    }
    bool save(bool as = false) {
        auto &d = current();
        if (d.largeSize) {
            if (as) {
                notify("Save As is unavailable for mapped files");
                return false;
            }
            return saveMapped(d);
        }
        auto path = d.path;
        if (as || path.isEmpty())
            path = QFileDialog::getSaveFileName(this, "Save text file", path);
        if (path.isEmpty())
            return false;
        auto write = [this, &path](bool normalize, bool overwrite) {
            auto view = current().editor->view();
            return object(workspace_write(model.get(), stack->currentIndex(), path.toUtf8().constData(),
                                          &view, normalize, overwrite));
        };
        auto result = write(false, false);
        if (result["unchanged"].toBool())
            return true;
        if (result["normalize"].toBool()) {
            if (QMessageBox::question(
                    this, "Mixed line endings", "Normalize mixed line endings to LF when saving?",
                    QMessageBox::Yes | QMessageBox::Cancel, QMessageBox::Cancel) != QMessageBox::Yes)
                return false;
            result = write(true, false);
        }
        if (result["conflict"].toBool()) {
            if (QMessageBox::warning(
                    this, "File changed",
                    "The file on disk has changed or was removed. Overwrite it with this document?",
                    QMessageBox::Yes | QMessageBox::Cancel, QMessageBox::Cancel) != QMessageBox::Yes)
                return false;
            result = write(true, true);
        }
        if (result.contains("error")) {
            QMessageBox::warning(this, "Save", result["error"].toString());
            return false;
        }
        auto &saved = current();
        saved.newline = result["newline"].toString();
        saved.path = result["path"].toString();
        saved.name = result["name"].toString();
        saved.editor->highlight->path = saved.path;
        saved.editor->highlight->refresh();
        saved.editor->markSaved();
        updateUi();
        persist();
        return true;
    }
    // Keep native dialog margins and control sizes. The close prompt used
    // to fix all four buttons to 76x28 and elide the filename before the
    // actual font/style had a chance to lay it out.
    int confirmClose(bool preview = false, int testAnswer = 0) {
        QDialog dialog(this);
        dialog.setObjectName("closeDocumentDialog");
        dialog.setWindowTitle("Close document");
        auto *layout = new QVBoxLayout(&dialog);
        auto *label = new QLabel("Save changes before closing?");
        layout->addWidget(label);
        auto *name = new QLineEdit(current().name);
        name->setReadOnly(true);
        name->setFrame(false);
        name->setCursorPosition(0);
        name->setAccessibleName("Document name");
        const auto fullPath=current().path.isEmpty()?current().name:current().path;
        name->setToolTip(QStringLiteral("<qt>%1</qt>").arg(fullPath.toHtmlEscaped()));
        name->setSizePolicy(QSizePolicy::Expanding,QSizePolicy::Fixed);
        layout->addWidget(name);
        auto *buttons = new QDialogButtonBox(&dialog);
        auto *cancel=buttons->addButton(QDialogButtonBox::Cancel);
        auto *discard=buttons->addButton(QDialogButtonBox::Discard);
        auto *keep=buttons->addButton("Keep",QDialogButtonBox::ActionRole);
        auto *save=buttons->addButton(QDialogButtonBox::Save);
        keep->setToolTip("Keep the document in closed buffer history");
        save->setDefault(true);
        for (auto pair : {std::pair{cancel,int(QMessageBox::Cancel)},
                          std::pair{discard,int(QMessageBox::Discard)},
                          std::pair{keep,Keep},std::pair{save,int(QMessageBox::Save)}}) {
            connect(pair.first,&QPushButton::clicked,&dialog,[&dialog,pair]{dialog.done(pair.second);});
            if(testAnswer==pair.second)QTimer::singleShot(0,pair.first,&QPushButton::click);
        }
        layout->addWidget(buttons);
        dialog.adjustSize();
        save->setFocus();
        if (preview) {
            dialog.show();
            QApplication::processEvents();
            const auto available=buttons->rect();
            bool fits=available.isValid()&&name->text()==current().name;
            for(auto *button:{cancel,discard,keep,save})
                fits&=available.contains(button->geometry())&&button->width()>=button->sizeHint().width()
                    &&button->height()>=button->sizeHint().height();
            const auto screenshot=qEnvironmentVariable("MYTED_DIALOG_SCREENSHOT");
            if(!screenshot.isEmpty())dialog.grab().save(screenshot);
            return fits?1:0;
        }
        return dialog.exec();
    }
    int chooseClosedBuffer(const QJsonArray &rows) {
        if(rows.isEmpty())return -1;
        QDialog dialog(this);
        dialog.setObjectName("closedBuffersDialog");
        dialog.setWindowTitle("Closed buffers");
        auto *layout=new QVBoxLayout(&dialog);
        auto *list=new QTreeWidget(&dialog);
        list->setObjectName("closedBuffersList");
        list->setHeaderLabels({"Document","Location"});
        list->setRootIsDecorated(false);
        list->setAlternatingRowColors(true);
        list->setSortingEnabled(false);
        list->setUniformRowHeights(true);
        list->setSelectionMode(QAbstractItemView::SingleSelection);
        list->setSelectionBehavior(QAbstractItemView::SelectRows);
        list->setTextElideMode(Qt::ElideMiddle);
        list->verticalScrollBar()->setObjectName("closedBuffersScrollBar");
        list->horizontalScrollBar()->setObjectName("closedBuffersScrollBar");
        const auto scratch=tr("Unsaved buffer");
        for(int index=0;index<rows.size();++index){
            const auto entry=rows[index].toObject();
            const auto path=entry["path"].toString();
            auto *item=new QTreeWidgetItem(list,{entry["name"].toString(),path.isEmpty()?scratch:path});
            item->setData(0,Qt::UserRole,index);
            item->setToolTip(0,QStringLiteral("<qt>%1</qt>").arg(item->text(0).toHtmlEscaped()));
            if(!path.isEmpty())item->setToolTip(1,QStringLiteral("<qt>%1</qt>").arg(path.toHtmlEscaped()));
        }
        list->header()->setSectionResizeMode(0,QHeaderView::Interactive);
        list->header()->setSectionResizeMode(1,QHeaderView::Stretch);
        list->header()->resizeSection(0,qMax(list->fontMetrics().horizontalAdvance("Document")*2,
            list->fontMetrics().averageCharWidth()*24));
        layout->addWidget(list);
        auto *buttons=new QDialogButtonBox(QDialogButtonBox::Cancel,&dialog);
        auto *open=buttons->addButton("Reopen",QDialogButtonBox::AcceptRole);
        open->setDefault(true);
        layout->addWidget(buttons);
        auto updateOpen=[list,open]{open->setEnabled(list->currentItem()&&list->currentItem()->isSelected());};
        connect(list,&QTreeWidget::itemSelectionChanged,&dialog,updateOpen);
        connect(buttons,&QDialogButtonBox::accepted,&dialog,&QDialog::accept);
        connect(buttons,&QDialogButtonBox::rejected,&dialog,&QDialog::reject);
        connect(list,&QTreeWidget::itemDoubleClicked,&dialog,[&dialog](QTreeWidgetItem *,int){dialog.accept();});
        // The most recently closed item is the same one Ctrl+Shift+T
        // would reopen. Keep backend order and a stored index for every row.
        list->setCurrentItem(list->topLevelItem(list->topLevelItemCount()-1));
        updateOpen();
        list->setFocus();
        const auto cap=screen()->availableGeometry().size();
        const auto em=list->fontMetrics().averageCharWidth(),line=list->fontMetrics().height();
        dialog.resize(qMin(cap.width(),qMax(dialog.sizeHint().width(),em*72)),
                      qMin(cap.height(),qMax(dialog.minimumSizeHint().height(),line*17)));
        return dialog.exec()==QDialog::Accepted&&list->currentItem()&&list->currentItem()->isSelected()
            ?list->currentItem()->data(0,Qt::UserRole).toInt():-1;
    }
    bool renameScratch(int index, QString name) {
        if (index < 0 || index >= docs.size() || !docs[index].path.isEmpty())
            return false;
        auto &d = docs[index];
        auto result = object(workspace_rename(model.get(), index, name.toUtf8().constData()));
        if (result.contains("error"))
            return false;
        if (result["name"].toString() == d.name)
            return true;
        if (!persist()) {
            take(workspace_rename(model.get(), index, d.name.toUtf8().constData()));
            return false;
        }
        d.name = result["name"].toString();
        d.editor->highlight->path = d.name;
        d.editor->highlight->refresh();
        updateUi();
        return true;
    }
    void beginRename(int index) {
        if (index < 0 || index >= docs.size() || !docs[index].path.isEmpty())
            return;
        const QPointer<Editor> editor(docs[index].editor);
        auto *field = new ScratchRename(editor,docs[index].name,tabs);
        editor->setRenameField(field);
        field->setMaxLength(256);
        field->setGeometry(tabs->tabRect(index).adjusted(2, 1, -20, -1));
        field->show();
        field->setFocus();
        field->selectAll();
        auto *cancel = new QShortcut(QKeySequence(Qt::Key_Escape), field);
        cancel->setContext(Qt::WidgetShortcut);
        const QPointer<QLineEdit> input(field);
        auto dismiss=[input,editor] {
            if(!input)return;
            if(editor&&editor->ownsRenameField(input))editor->setRenameField(nullptr);
            else input->deleteLater();
        };
        connect(cancel, &QShortcut::activated, field, dismiss);
        connect(field, &QLineEdit::returnPressed, this, [this, input, editor,dismiss] {
            if(!input||!editor||!editor->ownsRenameField(input)){dismiss();return;}
            const auto name=input->text();
            dismiss();
            for (int i = 0; i < docs.size(); ++i)
                if (docs[i].editor == editor) {
                    renameScratch(i,name);
                    break;
                }
        });
        connect(field, &QLineEdit::editingFinished, field, dismiss);
    }
    void closeDoc(int testAnswer = 0) {
        bool keep = false;
        if (current().editor->document()->isModified()) {
            auto answer = confirmClose(false, testAnswer);
            if (answer != Keep && answer != QMessageBox::Save && answer != QMessageBox::Discard)
                return;
            if (answer == QMessageBox::Save && !save())
                return;
            keep = answer == Keep;
        }
        int i = stack->currentIndex();
        if (!persist(false, i, keep))
            return;
        auto *editor = docs[i].editor;
        editor->retire();
        altPressed=false;
        docs.removeAt(i);
        stack->removeWidget(editor->scrollHost);
        {
            QSignalBlocker block(tabs);
            tabs->removeTab(i);
        }
        editor->scrollHost->deleteLater();
        if (docs.isEmpty())
            add();
        updateUi();
    }
    bool findLarge(const QString &needle, bool /*sensitive*/, bool backwards = false) {
        auto &d = current();
        if (!d.largeSize || needle.isEmpty())
            return false;
        auto path = d.path;
        QPointer<Editor> editor = d.editor;
        auto query = needle.toUtf8();
        auto c = editor->textCursor();
        auto origin = editor->origin(backwards ? c.selectionStart() : c.selectionEnd());
        QProgressDialog progress("Searching large file...", "Cancel", 0, 100, this);
        progress.setWindowModality(Qt::ApplicationModal);
        progress.setMinimumDuration(400);
        progress.setAutoClose(false);
        progress.setAutoReset(false);
        auto callback = [](void *ctx, quint64 done, quint64 total) -> bool {
            if (qEnvironmentVariableIsSet("MYTED_LARGE_SMOKE"))
                return true;
            auto *p = static_cast<QProgressDialog *>(ctx);
            p->setValue(total ? int(100.0 * done / total) : 0);
            QApplication::processEvents();
            return !p->wasCanceled();
        };
        auto found = large_search(path.toUtf8().constData(), query.constData(), query.size(), origin,
                                  backwards, callback, &progress);
        if (found < 0 || !editor)
            return false;
        for (auto &doc : docs)
            if (doc.editor == editor && doc.path == path) {
                if (!loadPage(doc, found))
                    return false;
                auto cursor = editor->textCursor();
                cursor.setPosition(0);
                cursor.setPosition(qMin(int(needle.size()), editor->document()->characterCount() - 1),
                                   QTextCursor::KeepAnchor);
                editor->setTextCursor(cursor);
                return true;
            }
        return false;
    }
    void findAgain(bool backwards) {
        if (lastFind.isEmpty()) {
            findReplace();
            return;
        }
        if (current().largeSize) {
            if (!findLarge(lastFind, true, backwards))
                notify("No further match");
            return;
        }
        auto *e = current().editor;
        Search re(lastFind, lastRegex, lastCase, lastWhole);
        auto cursor = e->textCursor();
        auto result = e->searchCurrent(re, backwards ? Search::Previous : Search::Next, cursor);
        if (result.ranges.isEmpty())
            return;
        int start = result.ranges[0], end = result.ranges[1];
        e->clearCursors();
        cursor.setPosition(start);
        cursor.setPosition(end, QTextCursor::KeepAnchor);
        e->setTextCursor(cursor);
    }
    HistoryGraph *historyGraph = nullptr;
    QDockWidget *historyPanel=nullptr;
    QTimer *historyRefresh=nullptr;
    bool historyDeferred=false;
    bool windowVisualExposed() const {
        return isVisible()&&!isMinimized()&&(!windowHandle()||windowHandle()->isExposed());
    }
    bool historyRequested() const {
        const int index=stack->currentIndex();
        return historyPanel&&historyRefresh&&!historyPanel->isHidden()&&index>=0&&index<docs.size();
    }
    bool historyExposed() const {
        return historyRequested()&&windowVisualExposed()&&historyPanel->isVisible();
    }
    void refreshHistoryIfExposed(){
        if(!historyRequested()){historyDeferred=false;return;}
        if(!historyExposed()){historyDeferred=true;return;}
        historyDeferred=false;
        current().editor->showHistory(historyPanel,historyGraph);
    }
    void syncVisualExposure(){
        const bool exposed=windowVisualExposed();
        const int index=stack->currentIndex();
        auto *active=index>=0&&index<docs.size()?docs[index].editor:nullptr;
        for(auto &d:docs)d.editor->setVisualExposure(exposed&&d.editor==active);
        syncSearchExposure(exposed);
        if(!exposed){
            if(historyRefresh&&historyRefresh->isActive()){historyRefresh->stop();historyDeferred=true;}
        }else if(historyDeferred)refreshHistoryIfExposed();
    }

    QWidget *searchPanel = nullptr, *replaceRow = nullptr, *tabStrip = nullptr;
    QLineEdit *findField = nullptr, *replaceField = nullptr;
    QLabel *searchMessage = nullptr;
    QCheckBox *regexBox = nullptr, *caseBox = nullptr, *wholeBox = nullptr;
    QTimer *searchTimer = nullptr;
    QPushButton *selectButton = nullptr;
    QFutureWatcher<SearchResult> counter;
    quint64 queryVersion = 0, countingVersion = 0;
    bool counting=false,countPending=false;
    std::optional<SearchResult> deferredCount;
    quint64 deferredCountVersion=0;
    bool searchRequested() const {const int index=stack->currentIndex();return searchPanel&&!searchPanel->isHidden()&&index>=0&&index<docs.size();}
    bool searchExposed() const {
        return searchRequested()&&windowVisualExposed();
    }
    void showCount(const SearchResult &result) {
        searchMessage->setText(result.count<0?result.output:QString("%1 matches").arg(result.count));
    }
    void syncSearchExposure(bool exposed){
        if(!searchTimer)return;
        if(!exposed){
            if(searchTimer->isActive()){searchTimer->stop();countPending=searchRequested();}
            return;
        }
        if(!searchRequested())return;
        if(deferredCount&&deferredCountVersion==queryVersion){showCount(*deferredCount);deferredCount.reset();}
        if(countPending&&!counting&&!searchTimer->isActive())countSearch();
    }
    void cancelSearchCount(){
        ++queryVersion;countPending=false;deferredCount.reset();searchTimer->stop();
    }
    void scheduleCount() {
        ++queryVersion;
        deferredCount.reset();
        countPending=searchRequested();
        // A timer debounces real query/document changes, not worker
        // completion. Hidden tabs/windows retain only the latest request.
        if(countPending&&searchExposed()){
            if(findField->text().isEmpty()){countSearch();return;}
            searchTimer->start(100);
        }else searchTimer->stop();
    }
    void closeSearch() {
        cancelSearchCount();
        searchPanel->hide();
        current().editor->setFocus();
    }
    void syncSearch() {
        lastFind = findField->text();
        lastRegex = regexBox->isChecked();
        lastCase = caseBox->isChecked();
        lastWhole = wholeBox->isChecked();
    }
    void countSearch() {
        cancelSearchCount();
        if(!searchRequested())return;
        if(!searchExposed()){countPending=true;return;}
        bool large=current().largeSize;
        for (auto *box : {regexBox,caseBox,wholeBox})box->setEnabled(!large);
        selectButton->setEnabled(!large);
        if(large){
            // Changing mutually dependent options must not recursively start
            // three identical count requests.
            QSignalBlocker regex(regexBox),whole(wholeBox),sensitive(caseBox);
            regexBox->setChecked(false);wholeBox->setChecked(false);caseBox->setChecked(true);
            replaceRow->hide();
        }
        syncSearch();
        if(large){
            searchMessage->setText("Whole-file literal search");
            return;
        }
        // Both literal and regex engines return exactly zero for an empty
        // pattern. Avoid copying the entire UTF-16 document and dispatching
        // a worker merely to obtain that constant.
        if(lastFind.isEmpty()){searchMessage->setText(QStringLiteral("0 matches"));return;}
        if(counting){countPending=true;return;}
        counting=true;
        countingVersion=queryVersion;
        Search re(lastFind,lastRegex,lastCase,lastWhole);
        counter.setFuture(QtConcurrent::run(
            [re,text=current().editor->searchSnapshot()]{return re.run(text,Search::Count);}));
    }
    void setupSearch(QVBoxLayout *layout) {
        searchPanel = new QWidget;
        searchPanel->setObjectName("searchPanel");
        searchPanel->setBackgroundRole(QPalette::Window);searchPanel->setAutoFillBackground(true);
        auto *outer = new QVBoxLayout(searchPanel);
        outer->setContentsMargins(6, 4, 6, 4);
        outer->setSpacing(3);
        auto *row = new SearchFlow;
        outer->addLayout(row);
        auto button = [this](QLayout *r, QString name, auto fn) {
            auto *b = new QPushButton(name);
            r->addWidget(b);
            connect(b, &QPushButton::clicked, this, fn);
            return b;
        };
        regexBox = new QCheckBox(".*");
        regexBox->setToolTip("Regular expression");
        caseBox = new QCheckBox("Aa");
        caseBox->setToolTip("Match case");
        wholeBox = new QCheckBox("Word");
        wholeBox->setToolTip("Whole word");
        for (auto *box : {regexBox, caseBox, wholeBox})
            row->addWidget(box);
        findField = new QLineEdit;
        findField->setPlaceholderText("Find");
        row->addWidget(findField);
        auto navigate = [this](bool backwards) {
            syncSearch();
            if (!lastFind.isEmpty())
                findAgain(backwards);
        };
        button(row, "Previous", [=] { navigate(true); });
        button(row, "Next", [=] { navigate(false); });
        selectButton = button(row, "Find all", [this] {
            syncSearch();
            if (lastFind.isEmpty() || current().largeSize)
                return;
            Search re(lastFind, lastRegex, lastCase, lastWhole);
            auto *e = current().editor;
            auto matches = e->matches(re);
            if (!matches.isEmpty()) {
                e->selectMatches(matches);
                closeSearch();
            }
        });
        button(row, "×", [this] { closeSearch(); });
        replaceRow = new QWidget;
        auto *r = new SearchFlow(replaceRow);
        outer->addWidget(replaceRow);
        replaceField = new QLineEdit;
        replaceField->setPlaceholderText("Replace");
        r->addWidget(replaceField);
        button(r, "Replace", [this] {
            syncSearch();
            auto *e = current().editor;
            if (lastFind.isEmpty() || e->isReadOnly() || current().largeSize)
                return;
            Search re(lastFind, lastRegex, lastCase, lastWhole);
            auto c = e->textCursor();
            auto result = e->searchCurrent(re, Search::Replace, c, replaceField->text());
            if (result.ranges.isEmpty()) {
                findAgain(false);
                return;
            }
            c.insertText(result.output);
            e->setTextCursor(c);
            findAgain(false);
            countSearch();
        });
        button(r, "Replace all", [this] {
            syncSearch();
            auto *e = current().editor;
            if (lastFind.isEmpty() || e->isReadOnly() || current().largeSize)
                return;
            Search re(lastFind, lastRegex, lastCase, lastWhole);
            int n = e->replaceAll(re, replaceField->text(), lastRegex);
            cancelSearchCount();
            if (n < 0)
                countSearch();
            else
                searchMessage->setText(QString("%1 replaced").arg(n));
        });
        searchMessage = new QLabel;
        outer->addWidget(searchMessage);
        layout->addWidget(searchPanel);
        searchPanel->hide();
        connect(&counter, &QFutureWatcher<SearchResult>::finished, this, [this] {
            counting=false;
            if(queryVersion==countingVersion&&searchRequested()){
                auto result=counter.result();
                if(searchExposed())showCount(result);
                else {deferredCount=std::move(result);deferredCountVersion=countingVersion;}
            }
            // No periodic retry while a long regex count runs. Only start
            // the newest requested count after this worker has completed,
            // and let any live input debounce finish first.
            if(countPending&&searchExposed()&&!searchTimer->isActive())countSearch();
        });
        searchTimer = new QTimer(searchPanel);
        searchTimer->setSingleShot(true);
        connect(searchTimer, &QTimer::timeout, this, [this] { countSearch(); });
        connect(findField, &QLineEdit::textChanged, this, [this] {
            syncSearch();
            scheduleCount();
        });
        for (auto *box : {regexBox, caseBox, wholeBox})
            connect(box, &QCheckBox::toggled, this, [this] {
                syncSearch();
                countSearch();
            });
        connect(findField, &QLineEdit::returnPressed, this, [=] { navigate(false); });
        auto *allShortcut = new QShortcut(QKeySequence("Alt+Return"), searchPanel);
        allShortcut->setContext(Qt::WidgetWithChildrenShortcut);
        connect(allShortcut, &QShortcut::activated, selectButton, &QPushButton::click);
        auto *esc = new QShortcut(QKeySequence(Qt::Key_Escape), searchPanel);
        esc->setContext(Qt::WidgetWithChildrenShortcut);
        connect(esc, &QShortcut::activated, this, [this] { closeSearch(); });
    }
    void findReplace(bool replace = false) {
        auto *e = current().editor;
        bool large = current().largeSize;
        if (!searchPanel->isVisible() && e->textCursor().hasSelection() &&
            !e->textCursor().selectedText().contains(QChar::ParagraphSeparator))
            findField->setText(e->textCursor().selectedText());
        if (large) {
            regexBox->setChecked(false);
            wholeBox->setChecked(false);
            caseBox->setChecked(true);
        }
        for (auto *box : {regexBox, caseBox, wholeBox})
            box->setEnabled(!large);
        selectButton->setEnabled(!large);
        replaceRow->setVisible(replace && !large);
        searchPanel->show();
        countSearch();
        findField->setFocus();
        findField->selectAll();
    }
    void preference(const char *key, bool value = true) {
        auto was = prefs;
        prefs = workspace_preferences(model.get(), key, value);
        if (was.fontSize == prefs.fontSize && was.dark == prefs.dark && was.systemTitle == prefs.systemTitle &&
            was.lineNumbers == prefs.lineNumbers && was.wrap == prefs.wrap)
            return;
        if (prefs.systemTitle != was.systemTitle) {
            auto state = windowState();
            setWindowFlag(Qt::FramelessWindowHint, !prefs.systemTitle);
            controls->setVisible(!prefs.systemTitle);
            show();
            setWindowState(state);
        }
        for (auto &d : docs) {
            if (was.fontSize != prefs.fontSize) {
                auto font = d.editor->font();
                font.setPointSize(prefs.fontSize);
                d.editor->setFont(font);
            }
            if (was.fontSize != prefs.fontSize || was.lineNumbers != prefs.lineNumbers)
                d.editor->showNumbers(prefs.lineNumbers);
            if (was.wrap != prefs.wrap)
                d.editor->setLineWrapMode(prefs.wrap ? QPlainTextEdit::WidgetWidth
                                                     : QPlainTextEdit::NoWrap);
        }
        refreshHistoryIfExposed();
        // Zoom repeats and other view preferences do not justify a full
        // synchronous recovery replacement per event. The Rust model fences
        // the next write as structural, and the existing metadata debounce
        // preserves any earlier content checkpoint.
        schedule(true);
    }
    void setSyntaxOverride(const QString &name) {
        auto *highlight = current().editor->highlight;
        if (highlight->overrideLanguage == name)
            return;
        highlight->overrideLanguage = name;
        highlight->refresh();
        if (!persist() && !timer.isActive())
            timer.start(5000);
    }
    void cycle(bool back) {
        tabs->setCurrentIndex(workspace_cycle(model.get(), stack->currentIndex(), back));
    }
    void themeEditor(Editor *editor) {
        // UI roles are inherited directly from Qt's live desktop palette.
        // The syntax engine only needs to know which background it is on.
        editor->highlight->dark=qApp->palette().color(QPalette::Base).lightness()<128;
    }
    bool paletteQueued=false;
    void refreshPalette() {
        paletteQueued=false;
        const auto native=qApp->palette();
        refreshTooltipPalette(native);
        refreshChromeControls();
        const auto chrome=TedSurface::palette(native,TedSurface::Region::Chrome);
        const auto side=TedSurface::palette(native,TedSurface::Region::Side);
        for(auto *region:{tabStrip,searchPanel,static_cast<QWidget*>(menuBar())})
            if(region&&region->palette()!=chrome)region->setPalette(chrome);
        if(historyPanel&&historyPanel->palette()!=side)historyPanel->setPalette(side);
        for(auto &d:docs){
            const bool usedDark=d.editor->highlight->dark;
            themeEditor(d.editor);
            if(usedDark!=d.editor->highlight->dark)d.editor->highlight->refresh();
            if(d.editor->isVisible()){
                d.editor->refreshGutter();
                if(!d.editor->extra.isEmpty())d.editor->paintCursors(false);
            }
        }
        refreshHistoryIfExposed();
    }
    void queuePaletteRefresh(){
        if(paletteQueued)return;
        paletteQueued=true;
        // Deliver once after Qt has propagated its new palette/style to the
        // actual widgets. No polling or overriding the global palette.
        QMetaObject::invokeMethod(this,[this]{refreshPalette();},Qt::QueuedConnection);
    }
    void theme() {refreshPalette();}

public:
    Window() {
        setWindowFlag(Qt::FramelessWindowHint);
        setMenuBar(new MenuBar);
        controls = new QWidget;
        auto *row = new QHBoxLayout(controls);
        row->setContentsMargins(0, 0, 0, 0);
        row->setSpacing(0);
        for (auto label : {"−", "□", "×"}) {
            auto *b = new QToolButton;
            if(QString(label)=="×"){b->setObjectName("closeWindow");closeWindowButton=b;}
            else if(QString(label)=="−"){b->setObjectName("minimizeWindow");minimizeButton=b;}
            else{b->setObjectName("maximizeWindow");maximizeButton=b;}
            b->setToolTip(QString(label) == "×"   ? "Close"
                          : QString(label) == "−" ? "Minimize"
                                                  : "Maximize or restore");
            b->setAccessibleName(b->toolTip());
            b->setAutoRaise(true);
            row->addWidget(b);
            connect(b, &QToolButton::clicked, this, [this, label] {
                if (QString(label) == "−")
                    showMinimized();
                else if (QString(label) == "×")
                    close();
                else if (isMaximized())
                    showNormal();
                else
                    showMaximized();
            });
        }
        auto *body = new QWidget;
        auto *layout = new QVBoxLayout(body);
        layout->setContentsMargins(0, 0, 0, 0);
        layout->setSpacing(0);
        auto *strip = tabStrip = new QWidget;
        strip->setObjectName("tabStrip");
        strip->setBackgroundRole(QPalette::Window);strip->setAutoFillBackground(true);
        auto *bar = new QHBoxLayout(strip);
        bar->setContentsMargins(0, 0, 0, 0);
        bar->setSpacing(0);
        tabs->setObjectName("editorTabs");tabs->setContextMenuPolicy(Qt::CustomContextMenu);
        connect(tabs, &QTabBar::customContextMenuRequested, this, [this](QPoint point) {
            int i = tabs->tabAt(point);
            if (i < 0 || i >= docs.size() || !docs[i].path.isEmpty())
                return;
            const QPointer<Editor> owner(docs[i].editor);
            QMenu menu(this);
            auto *rename = menu.addAction("Rename scratch buffer");
            owner->setRenameMenu(&menu);
            const auto *selected=menu.exec(tabs->mapToGlobal(point));
            if(owner)owner->clearRenameMenu(&menu);
            if(selected==rename&&owner&&!owner->retired())
                for(int row=0;row<docs.size();++row)
                    if(docs[row].editor==owner){beginRename(row);break;}
        });
        connect(tabs, &QTabBar::tabBarDoubleClicked, this, [this](int i) { beginRename(i); });
        tabs->setMovable(true);
        tabs->setExpanding(false);
        tabs->setElideMode(Qt::ElideRight);
        tabs->setUsesScrollButtons(true);
        tabs->setWhatsThis("Switch buffers with Ctrl+Tab and Ctrl+Shift+Tab.");
        tabs->setTabsClosable(false);
        tabs->setDrawBase(false);
        bar->addWidget(tabs, 1);
        auto *plus = newBufferButton = new QToolButton;
        plus->setObjectName("newBufferButton");plus->setText("+");
        plus->setToolTip("New buffer");plus->setAccessibleName("New buffer");
        plus->setAutoRaise(true);
        bar->addWidget(plus);
        bar->addWidget(controls);
        refreshChromeControls();
        layout->addWidget(strip);
        layout->addWidget(stack, 1);
        setupSearch(layout);
        connect(stack, &QStackedWidget::currentChanged, this, [this] {
            if(searchPanel&&!searchPanel->isHidden())scheduleCount();
        });
        connect(plus, &QToolButton::clicked, this, [this] { add(); });
        connect(tabs, &QTabBar::tabMoved, this, [this](int from, int to) {
            workspace_move(model.get(), from, to);
            auto *active = stack->currentWidget();
            auto d = docs.takeAt(from);
            docs.insert(to, d);
            QSignalBlocker block(stack);
            stack->removeWidget(d.editor->scrollHost);
            stack->insertWidget(to,d.editor->scrollHost);
            stack->setCurrentWidget(active);
            updateUi();
            schedule();
        });
        setAcceptDrops(true);
        connect(tabs, &QTabBar::currentChanged, this, [this](int i) {
            if (i < 0 || i >= docs.size())
                return;
            stack->setCurrentIndex(i);
            current().editor->setFocus();
            updateUi();
            schedule(true);
        });
        connect(tabs, &QTabBar::tabCloseRequested, this, [this](int i) {
            if (i < 0 || i >= docs.size())
                return;
            stack->setCurrentIndex(i);
            updateUi();
            closeDoc();
        });
        strip->installEventFilter(this);
        tabs->installEventFilter(this);
        qApp->installEventFilter(this);
        resize(900, 650);
        setCentralWidget(body);
        notice->setObjectName("notice");
        notice->setBackgroundRole(QPalette::Window);notice->setForegroundRole(QPalette::WindowText);
        notice->setAutoFillBackground(true);notice->setFrameStyle(QFrame::StyledPanel|QFrame::Plain);
        notice->setContentsMargins(10,6,10,6);
        notice->setTextFormat(Qt::PlainText);
        notice->setWordWrap(true);
        notice->setAttribute(Qt::WA_TransparentForMouseEvents);
        notice->hide();
        noticeTimer.setSingleShot(true);
        connect(&noticeTimer, &QTimer::timeout, notice, &QLabel::hide);
        menuBar()->setNativeMenuBar(false);
        auto *file = menuBar()->addMenu("&File");
        auto *edit = menuBar()->addMenu("&Edit");
        auto *selection = menuBar()->addMenu("Se&lection");
        auto *search = menuBar()->addMenu("&Search");
        auto *view = menuBar()->addMenu("&View");
        auto action = [this](QMenu *m, QString name, QKeySequence key, auto fn) {
            auto *a = m?m->addAction(name):new QAction(name,this);
            a->setShortcut(key);
            addAction(a);
            connect(a, &QAction::triggered, this, fn);
            return a;
        };
        auto editorAction = [&action](QMenu *m,QString name,QKeySequence key,auto fn){
            auto *a=action(m,name,key,fn);
            // Document editing chords are dispatched by Editor, never by
            // the window while a find/replace/rename field is focused.
            a->setShortcutContext(Qt::WidgetShortcut);
            return a;
        };
        action(view, "Document info", QKeySequence("Ctrl+I"), [this] { documentInfo(); });
        action(file, "New", QKeySequence::New, [this] { add(); });
        action(file, "Open...", QKeySequence::Open, [this] { open(); });
        action(file, "Save", QKeySequence::Save, [this] { save(); });
        action(file, "Save as...", QKeySequence::SaveAs, [this] { save(true); });
        auto *historyDock = new QDockWidget("Edit history", this);
        historyDock->setMinimumWidth(220);
        auto *historyTree = new HistoryGraph;historyDock->setWidget(historyTree);
        addDockWidget(Qt::RightDockWidgetArea,historyDock);historyDock->hide();
        historyGraph=historyTree;historyPanel=historyDock;historyRefresh=new QTimer(historyDock);historyRefresh->setSingleShot(true);
        connect(historyRefresh,&QTimer::timeout,this,[this]{refreshHistoryIfExposed();});
        action(view,"Edit history",QKeySequence("Ctrl+Shift+H"),[historyDock]{historyDock->setVisible(!historyDock->isVisible());});
        connect(historyDock,&QDockWidget::visibilityChanged,this,[this,historyTree,historyDock](bool visible){
            if(visible)refreshHistoryIfExposed();
            else{
                historyRefresh->stop();
                if(historyDock->isHidden()){historyDeferred=false;historyTree->clear();}
                else historyDeferred=historyRequested();
            }
        });
        connect(stack,&QStackedWidget::currentChanged,this,[this]{historyRefresh->stop();refreshHistoryIfExposed();});
        historyTree->activate=[this](int index){if(!docs.isEmpty())current().editor->jumpHistory(index);};
        auto *syntaxMenu = view->addMenu("Syntax");
        auto *automatic = syntaxMenu->addAction("Automatic");
        connect(automatic, &QAction::triggered, this, [this] {
            setSyntaxOverride({});
        });
        syntaxMenu->addSeparator();
        for (auto v : QJsonDocument::fromJson(take(syntax_languages())).array()) {
            auto name = v.toString();
            auto *a = syntaxMenu->addAction(name);
            connect(a, &QAction::triggered, this, [this, name] {
                setSyntaxOverride(name);
            });
        }
        // Paging is a document-specific capability. The action shortcuts
        // remain available only on mapped buffers, with contextual access
        // from Document info, never cluttering ordinary top-level menus.
        pageEditAction=action(nullptr, "Edit current page", QKeySequence("Ctrl+Shift+E"),
               [this] { enablePageEdit(current()); });
        pageNextAction=action(nullptr, "Next page", QKeySequence("Ctrl+PgDown"),
               [this] { navigatePage(current(), true); });
        pagePreviousAction=action(nullptr, "Previous page", QKeySequence("Ctrl+PgUp"),
               [this] { navigatePage(current(), false); });
        pageOffsetAction=action(nullptr, "Go to byte offset...", QKeySequence("Ctrl+Shift+G"), [this] {
            auto &d = current();
            if (!d.largeSize)
                return;
            bool ok;
            auto value = QInputDialog::getText(this, "Go to byte", "Byte offset", QLineEdit::Normal,
                                               QString::number(d.offset), &ok);
            if (ok) {
                bool valid;
                auto n = value.toLongLong(&valid);
                if (valid)
                    loadPage(d, n);
            }
        });
        pageEditAction->setToolTip("Enable editing of the visible page of this large document");
        for(auto *page:{pageEditAction,pagePreviousAction,pageNextAction,pageOffsetAction}){
            page->setShortcutVisibleInContextMenu(true);
            page->setEnabled(false);
        }
        action(nullptr, "Rename scratch buffer", QKeySequence("F2"),
               [this] { beginRename(stack->currentIndex()); });
        action(file, "Save all", QKeySequence("Ctrl+Alt+S"), [this] {
            auto *active = stack->currentWidget();
            for (int i = 0; i < docs.size(); ++i) {
                if (!docs[i].editor->document()->isModified())
                    continue;
                stack->setCurrentIndex(i);
                updateUi();
                if (!save())
                    break;
            }
            stack->setCurrentWidget(active);
            updateUi();
            schedule();
        });
        file->addSeparator();
        action(file,"Close buffer",QKeySequence::Close,[this]{closeDoc();});
        action(file, "Closed buffer history...", QKeySequence("Ctrl+Shift+O"), [this] {
            const int index=chooseClosedBuffer(archived());
            if(index>=0)reopenArchived(index);
        });
        action(file, "Reopen last closed buffer", QKeySequence("Ctrl+Shift+T"), [this] { reopenArchived(-1); });
        editorAction(edit,"Undo",QKeySequence::Undo,[this]{current().editor->undo();});
        auto *redoAction=editorAction(edit,"Redo",QKeySequence::Redo,[this]{current().editor->redo();});
        redoAction->setShortcuts(historyRedoKeys());
        edit->addSeparator();
        editorAction(edit,"Cut",QKeySequence::Cut,[this]{auto *e=current().editor;e->copySelection(!e->isReadOnly());});
        editorAction(edit,"Copy",QKeySequence::Copy,[this]{current().editor->copySelection(false);});
        editorAction(edit,"Paste",QKeySequence::Paste,[this]{current().editor->pasteAll();});
        edit->addSeparator();
        editorAction(edit,"Duplicate line or selection",QKeySequence("Ctrl+Shift+D"),[this]{current().editor->duplicate();});
        editorAction(edit,"Suggest word",QKeySequence("Ctrl+Space"),[this]{current().editor->suggest();});
        auto *lines=edit->addMenu("Lines");
        editorAction(lines,"Move up",QKeySequence("Ctrl+Shift+Up"),[this]{current().editor->lineCommand("moveUp");});
        editorAction(lines,"Move down",QKeySequence("Ctrl+Shift+Down"),[this]{current().editor->lineCommand("moveDown");});
        editorAction(lines,"Delete line",QKeySequence("Ctrl+Shift+K"),[this]{current().editor->lineCommand("deleteLine");});
        lines->addSeparator();
        editorAction(lines,"Indent",QKeySequence("Ctrl+]"),[this]{current().editor->lineCommand("indent");});
        editorAction(lines,"Unindent",QKeySequence("Ctrl+["),[this]{current().editor->lineCommand("unindent");});
        editorAction(selection,"Select all",QKeySequence::SelectAll,[this]{auto *e=current().editor;e->clearCursors();e->selectAll();});
        editorAction(selection,"Select line",QKeySequence("Ctrl+L"),[this]{current().editor->selectLine();});
        selection->addSeparator();
        auto *cursors=selection->addMenu("Multiple cursors");
        editorAction(cursors,"Add next occurrence",QKeySequence("Ctrl+D"),[this]{current().editor->addNext();});
        editorAction(cursors,"Select all occurrences",QKeySequence("Alt+F3"),[this]{current().editor->selectOccurrences();});
        editorAction(cursors,"Split selection into lines",QKeySequence("Ctrl+Shift+L"),[this]{current().editor->splitLines();});
        cursors->addSeparator();
        editorAction(cursors,"Add cursor above",QKeySequence("Ctrl+Alt+Up"),[this]{current().editor->addVertical(false);});
        editorAction(cursors,"Add cursor below",QKeySequence("Ctrl+Alt+Down"),[this]{current().editor->addVertical(true);});
        action(search,"Find",QKeySequence::Find,[this]{findReplace();});
        action(search,"Replace",QKeySequence("Ctrl+H"),[this]{findReplace(true);});
        search->addSeparator();
        action(search,"Find next",QKeySequence("F3"),[this]{findAgain(false);});
        action(search,"Find previous",QKeySequence("Shift+F3"),[this]{findAgain(true);});
        search->addSeparator();
        action(search,"Go to line...",QKeySequence("Ctrl+G"),[this]{
            bool ok;
            int n=QInputDialog::getInt(this,"Go to line","Line",
                current().editor->textCursor().blockNumber()+1,1,current().editor->document()->blockCount(),1,&ok);
            if(ok){
                current().editor->clearCursors();
                current().editor->setTextCursor(QTextCursor(current().editor->document()->findBlockByNumber(n-1)));
            }
        });
        view->addSeparator();
        action(view,"Zoom in",QKeySequence("Ctrl++"),[this]{preference("larger");});
        action(view,"Zoom out",QKeySequence("Ctrl+-"),[this]{preference("smaller");});
        action(view,"Reset zoom",QKeySequence("Ctrl+0"),[this]{preference("reset");});
        view->addSeparator();
        action(view, "Toggle wrap", QKeySequence(), [this] { preference("wrap", !prefs.wrap); });
        titleAction = view->addAction("System title bar");
        titleAction->setCheckable(true);
        connect(titleAction, &QAction::toggled, this,
                [this](bool enabled) { preference("systemTitle", enabled); });
        numbersAction = view->addAction("Line numbers");
        numbersAction->setCheckable(true);
        connect(numbersAction, &QAction::toggled, this,
                [this](bool enabled) { preference("lineNumbers", enabled); });
        timer.setSingleShot(true);
        connect(&writePoll, &QTimer::timeout, this, [this] {
            int state = workspace_poll(model.get());
            if (state == 1)
                return;
            writePoll.stop();
            if (state < 0) {
                notify("Recovery save failed", 10000);
                timer.start(5000);
            }
        });
        connect(&timer, &QTimer::timeout, this, [this] {
            if (docs.isEmpty())
                return;
            if (writePoll.isActive() || current().editor->displayVerticalBar()->isSliderDown() ||
                current().editor->displayHorizontalBar()->isSliderDown()) {
                schedule(!contentPending);
                return;
            }
            if (!persist(true))
                timer.start(5000);
        });
        restoring = true;
        auto root = object(workspace_load(model.get()));
        prefs = workspace_preferences(model.get(), nullptr, false);
        {
            QSignalBlocker a(titleAction), b(numbersAction);
            titleAction->setChecked(prefs.systemTitle);
            numbersAction->setChecked(prefs.lineNumbers);
        }
        setWindowFlag(Qt::FramelessWindowHint, !prefs.systemTitle);
        controls->setVisible(!prefs.systemTitle);
        for (auto v : root.value("documents").toArray())
            restoreDocument(v.toObject());
        if (docs.isEmpty())
            add();
        stack->setCurrentIndex(qBound(0, root.value("active").toInt(), int(docs.size()) - 1));
        restoring = false;
        theme();
        updateUi();
        menuBar()->hide();
        if (root["blocked"].toBool())
            notify("Unable to read session. Recovery writes disabled.");
        if (root.contains("recoveryBackup"))
            notify("Recovered last checkpoint. Backup in " + root["recoveryBackup"].toString(), 15000);
    }

protected:
    void dragEnterEvent(QDragEnterEvent *e) override {
        ted_file_drop::finish(*e,!ted_file_drop::paths(*e,true).isEmpty());
    }
    void dragMoveEvent(QDragMoveEvent *e) override {
        ted_file_drop::finish(*e,!ted_file_drop::paths(*e,false).isEmpty());
    }
    void dropEvent(QDropEvent *e) override {
        const auto paths=ted_file_drop::paths(*e,true);
        ted_file_drop::finish(*e,!paths.isEmpty()&&openDroppedPaths(paths));
    }
    void hideEvent(QHideEvent *event) override {QMainWindow::hideEvent(event);syncVisualExposure();}
    void showEvent(QShowEvent *event) override {QMainWindow::showEvent(event);syncVisualExposure();}
    void changeEvent(QEvent *event) override {
        QMainWindow::changeEvent(event);
        if(event->type()==QEvent::WindowStateChange){syncVisualExposure();chromeButton(maximizeButton,isMaximized()?QStyle::SP_TitleBarNormalButton:QStyle::SP_TitleBarMaxButton);}
        if(event->type()==QEvent::PaletteChange||event->type()==QEvent::StyleChange||event->type()==QEvent::FontChange||event->type()==QEvent::ApplicationFontChange)queuePaletteRefresh();
    }
    bool eventFilter(QObject *obj, QEvent *event) override {
        if((obj==qApp||obj==this)&&event->type()==QEvent::ApplicationPaletteChange)queuePaletteRefresh();
        if(obj==windowHandle()&&event->type()==QEvent::Expose)syncVisualExposure();

        // ShortcutOverride is handled before QAction dispatch, and the
        // app-wide Alt filter must not see a retired editor or its children.
        // Only input events need the short QObject ancestry walk.
        switch(event->type()){
        case QEvent::ShortcutOverride:case QEvent::Shortcut:
        case QEvent::KeyPress:case QEvent::KeyRelease:
        case QEvent::MouseButtonPress:case QEvent::MouseButtonRelease:
        case QEvent::MouseButtonDblClick:case QEvent::MouseMove:
        case QEvent::Wheel:case QEvent::ContextMenu:case QEvent::InputMethod:
        case QEvent::DragEnter:case QEvent::DragMove:case QEvent::Drop:
            for(auto *owner=obj;owner;owner=owner->parent()){
                if(auto *editor=dynamic_cast<Editor*>(owner);editor&&editor->retired()){
                    event->accept();return true;
                }
                if(auto *rename=dynamic_cast<ScratchRename*>(owner);rename&&rename->retired()){
                    event->accept();return true;
                }
                if(auto *popup=qobject_cast<QAbstractItemView*>(owner);popup&&popup->isWindow()
                   &&popup->property("mytedRetiredInput").toBool()){
                    event->accept();return true;
                }
            }
            break;
        default:break;
        }
        if (QApplication::activeModalWidget())
            return QMainWindow::eventFilter(obj, event);
        if(event->type()==QEvent::ShortcutOverride||event->type()==QEvent::KeyPress){
            auto *target=qobject_cast<QWidget*>(obj);
            auto *key=static_cast<QKeyEvent*>(event);
            const auto mods=key->modifiers();
            const bool bufferChord=(mods==Qt::ControlModifier||mods==(Qt::ControlModifier|Qt::ShiftModifier))&&
                (key->key()==Qt::Key_Tab||key->key()==Qt::Key_Backtab);
            if(bufferChord&&target&&target->window()==this&&!docs.isEmpty()){
                key->accept();
                // A queued key sent to a now-hidden (but still open) tab
                // must not cycle the current tab a second time.
                if(event->type()==QEvent::KeyPress&&target->isVisible())
                    cycle(key->key()==Qt::Key_Backtab||mods.testFlag(Qt::ShiftModifier));
                return true;
            }
        }
        if (event->type() == QEvent::KeyPress) {
            auto *key = static_cast<QKeyEvent *>(event);
            if (key->key() == Qt::Key_Alt && !key->isAutoRepeat()) {
                altPressed = true;
                return true;
            } else if (key->key() != Qt::Key_Alt)
                altPressed = false;
        } else if (event->type() == QEvent::KeyRelease) {
            auto *key = static_cast<QKeyEvent *>(event);
            if (key->key() == Qt::Key_Alt && altPressed && !key->isAutoRepeat() && isActiveWindow()) {
                altPressed = false;
                menuVisible = !menuVisible;
                menuBar()->setVisible(menuVisible);
                current().editor->setFocus();
                return true;
            }
        } else if (event->type() == QEvent::MouseButtonPress) {
            altPressed = false;
            // Keep the frameless resize corner without reserving a status row.
            auto *press = static_cast<QMouseEvent *>(event);
            if (!prefs.systemTitle && !isMaximized() && press->button() == Qt::LeftButton &&
                windowHandle() &&
                rect()
                    .adjusted(width() - 10, height() - 10, 0, 0)
                    .contains(mapFromGlobal(press->globalPosition().toPoint())) &&
                windowHandle()->startSystemResize(Qt::BottomEdge | Qt::RightEdge))
                return true;
            if (obj == tabs) {
                auto *mouse = static_cast<QMouseEvent *>(event);
                int index = tabs->tabAt(mouse->position().toPoint());
                if (index >= 0 && mouse->button() == Qt::MiddleButton) {
                    emit tabs->tabCloseRequested(index);
                    return true;
                }
            }
            if (obj == tabs && !prefs.systemTitle) {
                auto *mouse = static_cast<QMouseEvent *>(event);
                if (tabs->tabAt(mouse->position().toPoint()) < 0 && mouse->button() == Qt::LeftButton &&
                    windowHandle()) {
                    windowHandle()->startSystemMove();
                    return true;
                }
            }
        }
        return QMainWindow::eventFilter(obj, event);
    }

public:
    void openArguments(const QStringList &args) {
        for (auto path : args)
            openPath(path);
    }
    void activateEditor() {
        if (isMinimized())
            setWindowState(windowState() & ~Qt::WindowMinimized);
        show();
        raise();
        activateWindow();
        current().editor->setFocus();
    }

protected:
    void closeEvent(QCloseEvent *e) override {
        if (persist())
            e->accept();
        else if (QMessageBox::question(this, "Recovery failed", "Quit without saving recovery data?") ==
                 QMessageBox::Yes)
            e->accept();
        else
            e->ignore();
    }
};
static QIcon launcherIcon() {
    return QIcon::fromTheme("myted", QIcon(":/myted.svg"));
}
#include "../tests/qt_checks.hpp"
#include "../tests/live_highlight.hpp"
static void initIconResource() {
    Q_INIT_RESOURCE(myted);
}
extern "C" int run_ui(int argc, char **argv) {
    QApplication app(argc, argv);
    app.setStyle(new SharpMenuStyle(QStyleFactory::create(app.style()->objectName())));
    IconThemeFollower iconTheme;
    refreshTooltipPalette(app.palette());
    app.setApplicationName("MyTed");
    QFontDatabase::setApplicationEmojiFontFamilies({"Noto Color Emoji"});
    app.setDesktopFileName("myted");
    initIconResource();
    app.setWindowIcon(launcherIcon());
    if (qEnvironmentVariableIsSet("MYTED_SMOKE"))
        return smoke();
    if (qEnvironmentVariableIsSet("MYTED_BENCH"))
        return benchmark();
    if (qEnvironmentVariableIsSet("MYTED_LIVE_HIGHLIGHT_SMOKE"))
        return liveHighlightSmoke();
    // Refuse the native fixture before even opening a workspace lock in
    // an unapproved desktop. The normal application path is unchanged.
    if(qEnvironmentVariableIsSet("MYTED_NATIVE_FILE_DROP_SMOKE")&&
       (qEnvironmentVariable("MYTED_PRIVATE_NATIVE_DROP")!="1"||
        !QGuiApplication::platformName().startsWith("wayland")||
        !qEnvironmentVariableIsSet("WAYLAND_DISPLAY")||QFileInfo::exists("/home/a")))return 166;
    if(qEnvironmentVariableIsSet("MYTED_NATIVE_DELETE_SMOKE")&&
       (qEnvironmentVariable("MYTED_PRIVATE_NATIVE_DELETE")!="1"||
        !QGuiApplication::platformName().startsWith("wayland")||
        !qEnvironmentVariableIsSet("WAYLAND_DISPLAY")||QFileInfo::exists("/home/a")))return 168;
    auto lockPath = QString::fromUtf8(take(instance_lock_path()));
    if (lockPath.isEmpty()) {
        QMessageBox::warning(nullptr, "MyTed", "Cannot access the recovery directory.");
        return 2;
    }
    QLockFile lock(lockPath);
    if (!lock.tryLock(0)) {
        auto args = QJsonDocument(QJsonArray::fromStringList(app.arguments().mid(1)))
                        .toJson(QJsonDocument::Compact);
        if (instance_forward(args.constData()))
            return 0;
        QMessageBox::warning(nullptr, "MyTed", "Unable to contact the running editor.");
        return 2;
    }
    if (auto test = runWindowChecks(app))
        return *test;
    Window w;
    int fd = -1;
    std::unique_ptr<void, decltype(&instance_free)> server(instance_bind(&fd), instance_free);
    std::unique_ptr<QSocketNotifier> notifier;
    if (server) {
        notifier = std::make_unique<QSocketNotifier>(fd, QSocketNotifier::Read);
        QObject::connect(notifier.get(), &QSocketNotifier::activated, &w, [&] {
            // Never change the current tab while a save or close dialog owns it.
            if (QApplication::activeModalWidget()) {
                notifier->setEnabled(false);
                QTimer::singleShot(100, notifier.get(), [&] { notifier->setEnabled(true); });
                return;
            }
            for (auto request : QJsonDocument::fromJson(take(instance_ready(server.get()))).array()) {
                QStringList paths;
                for (auto v : request.toArray())
                    paths << v.toString();
                w.openArguments(paths);
                w.activateEditor();
            }
        });
    }
    w.openArguments(app.arguments().mid(1));
    w.show();
    if (qEnvironmentVariableIsSet("MYTED_SCREENSHOT")) {
        QTimer::singleShot(100, &w, [&] {
            w.grab().save(qEnvironmentVariable("MYTED_SCREENSHOT"));
            app.quit();
        });
    }
    return app.exec();
}
