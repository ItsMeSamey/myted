#include <QtWidgets>
#include <QtConcurrent>
#include <QSyntaxHighlighter>
#include <QRegularExpression>
#include <algorithm>
#include <memory>
#include <QStringDecoder>
#include <QStringEncoder>
#include <QTextBoundaryFinder>
#include <QLockFile>
#include <QLocalServer>
#include <QLocalSocket>
#include <QCryptographicHash>
extern "C" char *session_load();
extern "C" bool session_save(const char *);
extern "C" char *complete(const char *, const char *);
extern "C" void release_string(char *);
extern "C" void history_delta(const ushort *,size_t,const ushort *,size_t,size_t *,size_t *,size_t *);
extern "C" ushort *history_apply(const ushort *,size_t,size_t,size_t,const ushort *,size_t,size_t *);
extern "C" void *rope_new();
extern "C" void rope_free(void *);
extern "C" void rope_reset(void *,const ushort *,size_t);
extern "C" bool rope_edit(void *,size_t,size_t,const ushort *,size_t);
extern "C" ushort *rope_text(const void *,size_t *);
extern "C" void rope_text_free(ushort *,size_t);
extern "C" char *rope_replace_batch(const char *,const int *,size_t,const char *);
static QByteArray take(char *p) { QByteArray s(p); release_string(p); return s; }

extern "C" char *decode_file(const char *,size_t);
extern "C" char *encode_file(const char *,size_t,const char *,const char *,size_t *);
extern "C" void free_bytes(char *,size_t);
extern "C" bool large_replace(const char *,quint64,quint64,const char *,size_t,const char *,size_t);
extern "C" char *large_page(const char *,quint64,quint64 *,quint64 *,size_t *);
extern "C" qint64 large_search(const char *,const char *,size_t,quint64,bool,bool(*)(void *,quint64,quint64),void *);
static bool decodeText(const QByteArray &bytes,QString &text,QString &encoding,QString &newline){
    auto *decoded=decode_file(bytes.constData(),bytes.size());if(!decoded)return false;
    auto result=QJsonDocument::fromJson(take(decoded)).object();text=result["text"].toString();encoding=result["encoding"].toString();newline=result["newline"].toString();return !encoding.isEmpty();
}
static QByteArray encodeText(const QString &text,const QString &encoding,const QString &newline){
    auto utf8=text.toUtf8();size_t len=0;auto *data=encode_file(utf8.constData(),utf8.size(),encoding.toUtf8().constData(),newline.toUtf8().constData(),&len);QByteArray bytes(data,len);free_bytes(data,len);return bytes;
}
static QByteArray fingerprint(const QString &path){
    QFile f(path);if(!f.open(QIODevice::ReadOnly))return {};
    QCryptographicHash hash(QCryptographicHash::Sha256);if(!hash.addData(&f))return {};return hash.result();
}
extern "C" char *syntax_languages();
extern "C" void *syntax_cache_new();
extern "C" void syntax_cache_free(void *);
extern "C" char *syntax_cached(void *,const char *,const char *,bool);
extern "C" char *syntax_highlight(const char *,const char *,bool);
class Highlight : public QSyntaxHighlighter {
    struct Span {int start,length;QColor color;};
    std::shared_ptr<void> cache{syntax_cache_new(),syntax_cache_free};
    QList<Span> spans;int appliedStart=0,appliedEnd=0;QTimer timer;QFutureWatcher<QByteArray> worker;quint64 generation=0,running=0;bool pending=false;int requestedStart=0,runningStart=0,coveredStart=-1,coveredEnd=-1;
    void applyResult(const QByteArray &bytes){auto result=QJsonDocument::fromJson(bytes).object();spans.clear();language=result["language"].toString("Plain Text");for(auto v:result["spans"].toArray()){auto a=v.toArray();spans.append({runningStart+a[0].toInt(),a[1].toInt(),QColor(a[2].toString())});}std::sort(spans.begin(),spans.end(),[](auto a,auto b){return a.start<b.start;});if(document()->characterCount()>8*1024*1024){
        auto update=[this](int a,int b){if(b<=a)return;for(auto block=document()->findBlock(a);block.isValid()&&block.position()<b;block=block.next()){
            QList<QTextLayout::FormatRange> formats;int start=block.position(),end=start+block.length()-1;
            auto it=std::lower_bound(spans.begin(),spans.end(),start,[](auto span,int pos){return span.start+span.length<=pos;});
            for(;it!=spans.end()&&it->start<end;++it){int lo=qMax(start,it->start),hi=qMin(end,it->start+it->length);if(hi>lo){QTextCharFormat f;f.setForeground(it->color);formats.append({lo-start,hi-lo,f});}}
            block.layout()->setFormats(formats);
        }document()->markContentsDirty(a,b-a);};
        update(appliedStart,appliedEnd);update(coveredStart,coveredEnd);appliedStart=coveredStart;appliedEnd=coveredEnd;
    }else rehighlight();if(changed)changed();}
public:
    QString path,overrideLanguage,language="Plain Text";std::function<void()> changed;
    bool dark=true;
    Highlight(QTextDocument *d):QSyntaxHighlighter(d){
        timer.setSingleShot(true);timer.setInterval(180);
        connect(&timer,&QTimer::timeout,this,[this]{refresh();});
        watchDocument(d);
        connect(&worker,&QFutureWatcher<QByteArray>::finished,this,[this]{pending=false;if(running==generation)applyResult(worker.result());else if(!timer.isActive())timer.start(0);});
        timer.start();
    }
    void watchDocument(QTextDocument *d){connect(d,&QTextDocument::contentsChange,this,[this](int,int removed,int added){if(removed||added){++generation;spans.clear();coveredStart=coveredEnd=-1;timer.start();}});}
    void viewportAt(int position){
        if(!document()||document()->characterCount()<=8*1024*1024)return;
        if(position>=coveredStart&&position<coveredEnd-65536)return;
        if(position>=requestedStart&&position<requestedStart+65536&&timer.isActive())return;
        requestedStart=qMax(0,position-65536);++generation;timer.start(80);
    }
    void refresh(){
        if(!document())return;
        ++generation;if(pending)return;
        auto source=(overrideLanguage.isEmpty()?path:"syntax:"+overrideLanguage).toUtf8();bool theme=dark;
        QString text;runningStart=0;
        if(document()->characterCount()>8*1024*1024){
            auto block=document()->findBlock(qBound(0,requestedStart,document()->characterCount()-1));runningStart=block.position();
            // Use a bounded window with leading context, even for very long lines.
            if(requestedStart-runningStart>65536)runningStart=requestedStart;
            QTextCursor c(document());c.setPosition(runningStart);c.setPosition(qMin(document()->characterCount()-1,runningStart+512*1024),QTextCursor::KeepAnchor);text=c.selectedText().replace(QChar::ParagraphSeparator,'\n');
            if(!text.isEmpty()&&text.front().isLowSurrogate()){text.remove(0,1);++runningStart;}
            if(!text.isEmpty()&&text.back().isHighSurrogate())text.chop(1);
        }else text=document()->toPlainText();
        coveredStart=runningStart;coveredEnd=runningStart+text.size();
        if(runningStart>0&&overrideLanguage.isEmpty()&&language!="Plain Text")source=("syntax:"+language).toUtf8();
        auto bytes=text.toUtf8();running=generation;pending=true;
        worker.setFuture(QtConcurrent::run([source,bytes,theme,cache=cache]{return take(syntax_cached(cache.get(),source.constData(),bytes.constData(),theme));}));
    }
    void waitForHighlight(){
        for(int i=0;i<4;++i){if(pending){worker.waitForFinished();QApplication::processEvents();}if(!pending&&running==generation)return;timer.stop();refresh();}
    }
    void highlightBlock(const QString &s) override {int start=currentBlock().position(),end=start+s.size();auto it=std::lower_bound(spans.begin(),spans.end(),start,[](auto a,int b){return a.start+a.length<=b;});for(;it!=spans.end()&&it->start<end;++it){int a=qMax(start,it->start),b=qMin(end,it->start+it->length);if(b>a)setFormat(a-start,b-a,it->color);}}
};

class Editor : public QPlainTextEdit {
    QWidget *gutter;
    void *rope=rope_new();
    QMetaObject::Connection ropeConnection;
    int changeCount=0,changePos=0,changeRemoved=0;QString changeInserted;
    QString rawText() const {auto text=document()->toRawText();text.replace(QChar::ParagraphSeparator,'\n');return text;}
    void resetRope(){auto text=rawText();rope_reset(rope,text.utf16(),text.size());}
    void bindRope(){
        QObject::disconnect(ropeConnection);resetRope();
        ropeConnection=connect(document(),&QTextDocument::contentsChange,this,[this](int pos,int removed,int added){
            // Qt includes an implicit final paragraph marker in some change notifications.
            int end=document()->characterCount()-1;
            if(pos>end||pos+added>end){changeCount=2;resetRope();return;}
            QTextCursor c(document());c.setPosition(pos);c.setPosition(pos+added,QTextCursor::KeepAnchor);
            auto text=c.selectedText();text.replace(QChar::ParagraphSeparator,'\n');
            if(!rope_edit(rope,pos,removed,text.utf16(),text.size())){changeCount=2;resetRope();}else if(++changeCount==1){changePos=pos;changeRemoved=removed;changeInserted=text;}
        });
    }
    struct Revision {int parent=-1,preferred=-1;QByteArray text;QDateTime time;QList<QPair<int,int>> cursors;int offset=-1,removed=0;};
    QList<Revision> revisions;
    mutable QJsonArray serializedHistory;mutable QSet<int> historyDirty;
    int revision=-1,savedRevision=-1;
    bool switching=false;
    QString revisionText(int index) const {
        QList<int> path;while(index>=0&&revisions[index].offset>=0){path.append(index);index=revisions[index].parent;}
        if(index<0)return {};
        auto text=QString::fromUtf8(qUncompress(revisions[index].text));
        for(auto it=path.crbegin();it!=path.crend();++it){const auto &r=revisions[*it];auto inserted=QString::fromUtf8(qUncompress(r.text));size_t len=0;auto *result=history_apply(text.utf16(),text.size(),r.offset,r.removed,inserted.utf16(),inserted.size(),&len);if(!result)return {};text=QString::fromUtf16(reinterpret_cast<const char16_t*>(result),len);rope_text_free(result,len);}return text;
    }
    QString historyText;
    QByteArray packedText() const {return qCompress(rawText().toUtf8(),1);}
    QList<QPair<int,int>> cursorState() const {QList<QPair<int,int>> out;auto all=extra;all.prepend(textCursor());for(auto c:all)out.append({c.anchor(),c.position()});return out;}
    void recordRevision(){
        if(switching){changeCount=0;return;}
        int parent=revision;int next=revisions.size();
        Revision node{parent,-1,{},QDateTime::currentDateTime(),cursorState()};
        bool direct=parent>=0&&next%64!=0&&changeCount==1&&changePos>=0&&changeRemoved>=0&&changePos+changeRemoved<=historyText.size()&&historyText.size()-changeRemoved+changeInserted.size()==document()->characterCount()-1;
        if(direct&&((changePos<historyText.size()&&historyText[changePos].isLowSurrogate())||(changePos+changeRemoved<historyText.size()&&historyText[changePos+changeRemoved].isLowSurrogate())))direct=false;
        changeCount=0;
        if(direct){
            if(historyText.mid(changePos,changeRemoved)==changeInserted)return;
            node.offset=changePos;node.removed=changeRemoved;node.text=qCompress(changeInserted.toUtf8(),1);
            historyText.replace(changePos,changeRemoved,changeInserted);
        }else{
            auto text=rawText();if(parent>=0&&historyText==text)return;
            if(parent<0||next%64==0)node.text=qCompress(text.toUtf8(),1);
            else{size_t offset,removed,inserted;history_delta(historyText.utf16(),historyText.size(),text.utf16(),text.size(),&offset,&removed,&inserted);node.offset=offset;node.removed=removed;node.text=qCompress(text.mid(offset,inserted).toUtf8(),1);}
            historyText=text;
        }
        revision=next;revisions.append(node);historyDirty.insert(revision);if(parent>=0){revisions[parent].preferred=revision;historyDirty.insert(parent);}
    }
    void restoreRevision(int index){
        if(index<0||index>=revisions.size()||index==revision)return;
        revisions[revision].cursors=cursorState();historyDirty.insert(revision);if(revisions[index].parent>=0){auto parent=revisions[index].parent;revisions[parent].preferred=index;historyDirty.insert(parent);}switching=true;clearCursors();revision=index;
        historyText=revisionText(index);QPlainTextEdit::setPlainText(historyText);resetRope();
        QList<QTextCursor> all;for(auto pair:revisions[index].cursors){QTextCursor c(document());c.setPosition(qBound(0,pair.first,document()->characterCount()-1));c.setPosition(qBound(0,pair.second,document()->characterCount()-1),QTextCursor::KeepAnchor);all.append(c);}selectMatches(all);
        document()->setModified(revision!=savedRevision);switching=false;emit textChanged();
    }
    void replaceDocument(const QString &text,int pos){
        switching=true;clearCursors();auto *old=document();auto *fresh=new QTextDocument(documentOwner);fresh->setDocumentLayout(new QPlainTextDocumentLayout(fresh));fresh->setDefaultFont(old->defaultFont());fresh->setDocumentMargin(old->documentMargin());fresh->setUndoRedoEnabled(false);fresh->setPlainText(text);
        highlight->setDocument(nullptr);setDocument(fresh);bindRope();highlight->setDocument(fresh);highlight->watchDocument(fresh);highlight->refresh();old->deleteLater();
        auto c=textCursor();c.setPosition(qBound(0,pos,document()->characterCount()-1));setTextCursor(c);document()->setModified(true);switching=false;changeCount=0;recordRevision();emit textChanged();
    }
    QObject *documentOwner=new QObject(this);
    bool numbers=true;
    int gutterWidth() const {return numbers?fontMetrics().horizontalAdvance('9')*qMax(2,QString::number(blockCount()).size())+12:0;}
    void updateGutter(){setViewportMargins(gutterWidth(),0,0,0);auto r=contentsRect();gutter->setGeometry(r.left(),r.top(),gutterWidth(),r.height());gutter->setVisible(numbers);gutter->update();}
    void drawGutter(){
        QPainter p(gutter);p.fillRect(gutter->rect(),highlight->dark?QColor("#303841"):QColor("#f3f4f5"));
        auto block=firstVisibleBlock();int top=qRound(blockBoundingGeometry(block).translated(contentOffset()).top());
        while(block.isValid()&&top<gutter->height()){
            int height=qRound(blockBoundingRect(block).height());
            if(block.isVisible()&&top+height>=0){
                bool active=block.blockNumber()==textCursor().blockNumber();
                if(active)p.fillRect(0,top,gutter->width(),fontMetrics().height(),highlight->dark?QColor("#454f5a"):QColor("#e0e5ea"));
                p.setPen(active?(highlight->dark?QColor("#dce4ed"):QColor("#26323c")):(highlight->dark?QColor("#8996a3"):QColor("#77818b")));
                p.drawText(0,top,gutter->width()-6,fontMetrics().height(),Qt::AlignRight|Qt::AlignVCenter,QString::number(block.blockNumber()+1));
            }
            top+=height;block=block.next();
        }
    }
protected:
    bool eventFilter(QObject *o,QEvent *e) override {if(o==gutter&&e->type()==QEvent::Paint){drawGutter();return true;}return QPlainTextEdit::eventFilter(o,e);}
    void resizeEvent(QResizeEvent *e) override {QPlainTextEdit::resizeEvent(e);updateGutter();}
    void paintEvent(QPaintEvent *e) override {
        QPlainTextEdit::paintEvent(e);QPainter p(viewport());p.setPen(QColor("#e8b675"));
        for(auto c:extra)if(!c.hasSelection()){auto r=cursorRect(c);p.drawLine(r.topLeft(),r.bottomLeft());}
    }
public:
    void setPlainText(const QString &text){switching=true;clearCursors();document()->setUndoRedoEnabled(false);QPlainTextEdit::setPlainText(text);resetRope();revisions.clear();serializedHistory=QJsonArray();historyDirty.clear();revision=-1;savedRevision=-1;switching=false;recordRevision();savedRevision=revision;}
    QJsonObject historyJson() const {
        auto encode=[this](int i){auto r=revisions[i];if(i==revision)r.cursors=cursorState();QJsonArray cursors;for(auto c:r.cursors)cursors.append(QJsonArray{c.first,c.second});return QJsonObject{{"parent",r.parent},{"preferred",r.preferred},{"text",QString::fromLatin1(r.text.toBase64())},{"time",r.time.toString(Qt::ISODateWithMs)},{"cursors",cursors},{"offset",r.offset},{"removed",r.removed}};};
        while(serializedHistory.size()<revisions.size())serializedHistory.append(encode(serializedHistory.size()));
        if(revision>=0)historyDirty.insert(revision);
        for(int i:historyDirty)if(i>=0&&i<serializedHistory.size())serializedHistory.replace(i,encode(i));
        historyDirty.clear();return {{"nodes",serializedHistory},{"current",revision},{"saved",savedRevision}};
    }
    void loadHistory(const QJsonObject &o){auto nodes=o["nodes"].toArray();int active=o["current"].toInt(-1);if(active<0||active>=nodes.size())return;QList<Revision> loaded;for(int i=0;i<nodes.size();++i){auto n=nodes[i].toObject();int parent=n["parent"].toInt(-1),preferred=n["preferred"].toInt(-1);if(parent>=i||parent< -1||preferred>=nodes.size()||preferred< -1)return;QList<QPair<int,int>> cursors;for(auto v:n["cursors"].toArray()){auto a=v.toArray();if(a.size()==2)cursors.append({a[0].toInt(),a[1].toInt()});}loaded.append({parent,preferred,QByteArray::fromBase64(n["text"].toString().toLatin1()),QDateTime::fromString(n["time"].toString(),Qt::ISODateWithMs),cursors,n["offset"].toInt(-1),n["removed"].toInt()});}auto old=revisions;revisions=loaded;if(revisionText(active)!=rawText()){revisions=old;return;}serializedHistory=QJsonArray();historyDirty.clear();revision=active;historyText=rawText();savedRevision=qBound(-1,o["saved"].toInt(-1),int(revisions.size())-1);}
    void showHistory(QWidget *panel,QGraphicsView *view){
        auto *scene=view->scene();scene->clear();QList<int> lanes;QHash<int,int> children;int nextLane=0;
        for(int i=0;i<revisions.size();++i){int p=revisions[i].parent;int lane=p<0?nextLane++:children[p]++==0?lanes[p]:nextLane++;lanes.append(lane);}
        auto point=[&](int i){return QPointF(18+lanes[i]*24,20+i*32);};
        for(int i=0;i<revisions.size();++i){int p=revisions[i].parent;if(p<0)continue;auto a=point(p),b=point(i);QPainterPath path(a);path.cubicTo(a.x(),b.y()-12,b.x(),a.y()+12,b.x(),b.y());scene->addPath(path,QPen(QColor("#8293a5"),1.5));}
        for(int i=0;i<revisions.size();++i){auto p=point(i);auto *dot=scene->addEllipse(p.x()-5,p.y()-5,10,10,QPen(Qt::NoPen),QBrush(i==revision?QColor("#e8b675"):QColor("#91b9df")));dot->setData(0,i);auto *label=scene->addSimpleText(QString("%1   %2%3").arg(i).arg(revisions[i].time.toString("HH:mm:ss")).arg(i==savedRevision?"  saved":""));label->setBrush(palette().color(QPalette::Text));label->setPos(28+nextLane*24,p.y()-10);label->setData(0,i);}
        scene->setSceneRect(scene->itemsBoundingRect().adjusted(-8,-8,8,8));if(revision>=0)view->ensureVisible(QRectF(point(revision),QSizeF(10,10)));panel->show();
    }
    QString historySignature() const {return QString::number(revision)+":"+QString::number(revisions.size())+":"+QString::number(savedRevision);}
    void jumpHistory(int i){if(!isReadOnly())restoreRevision(i);}
    QString toPlainText() const {size_t len=0;auto *data=rope_text(rope,&len);auto text=QString::fromUtf16(reinterpret_cast<const char16_t*>(data),len);rope_text_free(data,len);return text;}
    ~Editor() override {QObject::disconnect(ropeConnection);rope_free(rope);}
    void showNumbers(bool enabled){numbers=enabled;updateGutter();}
    void refreshGutter(){gutter->update();}
    int visibleGutterWidth() const{return gutterWidth();}

public:
    std::function<void(const QList<QUrl>&)> fileDrop;
    std::function<void(bool)> pageScroll;
    QList<QTextCursor> extra;
    Highlight *highlight;
    QCompleter *completer;
    QStringListModel *words;
    Editor() {
        setFrameShape(QFrame::NoFrame); setTabStopDistance(32);document()->setDocumentMargin(2);
        QFont editorFont("Noto Sans Mono",10);editorFont.setStyleHint(QFont::Monospace);setFont(editorFont); setLineWrapMode(QPlainTextEdit::WidgetWidth);
        document()->setParent(documentOwner);document()->setUndoRedoEnabled(false);bindRope();highlight = new Highlight(document());highlight->setParent(this);
        gutter=new QWidget(this);gutter->installEventFilter(this);
        connect(this,&QPlainTextEdit::blockCountChanged,this,[this]{updateGutter();});
        connect(this,&QPlainTextEdit::updateRequest,this,[this](const QRect &,int dy){gutter->update();if(dy)highlight->viewportAt(firstVisibleBlock().position());});
        connect(this,&QPlainTextEdit::cursorPositionChanged,this,[this]{gutter->update();});
        updateGutter();
        connect(this,&QPlainTextEdit::textChanged,this,[this]{recordRevision();});
        words = new QStringListModel(this); completer = new QCompleter(words, this);
        completer->setWidget(this); completer->setCaseSensitivity(Qt::CaseInsensitive);
        connect(completer, QOverload<const QString &>::of(&QCompleter::activated), this, [this](const QString &word) {
            auto c = textCursor(); c.select(QTextCursor::WordUnderCursor); c.insertText(word); setTextCursor(c);
        });
    }
    void paintCursors() {
        QList<QTextEdit::ExtraSelection> selections;
        for (auto c : extra) {
            QTextEdit::ExtraSelection s; s.cursor = c;
            if (!s.cursor.hasSelection()) continue;
            s.format.setBackground(QColor("#52799c")); selections.append(s);
        }
        setExtraSelections(selections);viewport()->update();
    }
    void addNext() {
        auto c = textCursor(); if (!c.hasSelection()) { c.select(QTextCursor::WordUnderCursor); setTextCursor(c); }
        if (!c.hasSelection()) return;
        auto start=extra.isEmpty()?c:extra.last();start.setPosition(start.selectionEnd());
        auto next=document()->find(c.selectedText(),start,QTextDocument::FindCaseSensitively);
        if(next.isNull())next=document()->find(c.selectedText(),0,QTextDocument::FindCaseSensitively);
        if(!next.isNull()&&next!=c&&!extra.contains(next)){extra.append(next);paintCursors();}
    }
    QList<QTextCursor> matches(const QRegularExpression &re) {
        QList<QTextCursor> out;
        if(!re.isValid() || re.pattern().isEmpty()) return out;
        auto text=toPlainText();auto it=re.globalMatch(text);
        QTextCursor c(document());
        while(it.hasNext()) {
            auto m=it.next();
            c.setPosition(m.capturedStart()); c.setPosition(m.capturedEnd(),QTextCursor::KeepAnchor);out.append(c);
        }
        return out;
    }
    void selectMatches(QList<QTextCursor> all) {
        if(all.isEmpty()) return;
        extra=all; auto first=extra.takeFirst();setTextCursor(first);paintCursors();
    }
    void undo(){if(!isReadOnly()&&revision>=0)restoreRevision(revisions[revision].parent);}
    void redo(){if(!isReadOnly()&&revision>=0)restoreRevision(revisions[revision].preferred);}
    void markSaved(){savedRevision=revision;document()->setModified(false);}
    void addVertical(bool down){
        auto all=extra;all.prepend(textCursor());auto edge=all.first();
        for(auto c:all)if(down?c.position()>edge.position():c.position()<edge.position())edge=c;
        auto c=edge;if(c.movePosition(down?QTextCursor::Down:QTextCursor::Up)&&!all.contains(c)){extra.append(c);paintCursors();}
    }
    void splitLines(){
        auto cursors=extra;cursors.prepend(textCursor());QList<QTextCursor> all;
        for(auto c:cursors){if(!c.hasSelection()){all.append(c);continue;}int start=c.selectionStart(),end=c.selectionEnd();
            for(auto b=document()->findBlock(start);b.isValid()&&b.position()<end;b=b.next()){
                QTextCursor line(b);line.setPosition(qMax(start,b.position()));line.setPosition(qMin(end,b.position()+b.length()-1),QTextCursor::KeepAnchor);if(!all.contains(line))all.append(line);
            }
        }
        selectMatches(all);
    }
    void selectLine(){each([](QTextCursor &c){int start=c.selectionStart(),end=c.selectionEnd();auto doc=c.document();auto first=doc->findBlock(start),last=doc->findBlock(end);if(c.hasSelection()&&end==last.position()&&last!=first)last=last.previous();c.setPosition(first.position());c.setPosition(last.next().isValid()?last.next().position():last.position()+last.length()-1,QTextCursor::KeepAnchor);});}
    void duplicate(){if(isReadOnly())return;each([](QTextCursor &c){if(c.hasSelection()){auto text=c.selectedText().replace(QChar::ParagraphSeparator,'\n');c.setPosition(c.selectionEnd());c.insertText(text);}else{auto text=c.block().text();c.movePosition(QTextCursor::EndOfBlock);c.insertText("\n"+text);}});}
    void pasteAll(){
        if(isReadOnly())return;
        auto text=QApplication::clipboard()->text();auto parts=text.split('\n');if(parts.size()>1&&parts.last().isEmpty())parts.removeLast();
        if(parts.size()!=extra.size()+1){insertAll(text);return;}
        auto all=extra;all.append(textCursor());std::sort(all.begin(),all.end(),[](auto a,auto b){return a.selectionStart()<b.selectionStart();});
        // Overlapping selections use the normal merged replacement path.
        for(int i=1;i<all.size();++i)if(all[i].selectionStart()<all[i-1].selectionEnd()){insertAll(text);return;}
        auto primary=textCursor();int index=all.indexOf(primary);primary.beginEditBlock();for(int i=all.size()-1;i>=0;--i)all[i].insertText(parts[i]);primary.endEditBlock();primary=all.takeAt(index);extra=all;setTextCursor(primary);paintCursors();
    }
    void selectOccurrences() {
        auto c=textCursor();if(!c.hasSelection())c.select(QTextCursor::WordUnderCursor);
        if(c.hasSelection())selectMatches(matches(QRegularExpression(QRegularExpression::escape(c.selectedText()))));
    }
    void each(std::function<void(QTextCursor&)> fn) {
        auto primary=textCursor(); auto all=extra;all.append(primary);
        std::sort(all.begin(),all.end(),[](auto a,auto b){return a.selectionStart()>b.selectionStart();});
        int index=all.indexOf(primary);primary.beginEditBlock();
        for(auto &c:all)fn(c);
        primary.endEditBlock();primary=all.takeAt(index);extra.clear();QSet<QPair<int,int>> seen;seen.insert({primary.anchor(),primary.position()});for(auto c:all){QPair<int,int> key{c.anchor(),c.position()};if(!seen.contains(key)){seen.insert(key);extra.append(c);}}setTextCursor(primary);paintCursors();
    }
    void insertAll(const QString &value) {
        if(isReadOnly())return;

        auto primary=textCursor();auto all=extra;all.append(primary);
        struct Range{int start,end;bool primary;};
        QList<Range> ranges;for(auto c:all)ranges.append({c.selectionStart(),c.selectionEnd(),c==primary});
        std::sort(ranges.begin(),ranges.end(),[](auto a,auto b){return a.start<b.start||(a.start==b.start&&a.end<b.end);});
        QList<Range> merged;for(auto r:ranges){if(!merged.isEmpty()&&r.start<=merged.last().end&&(r.start<merged.last().end||r.start==merged.last().start)){auto &last=merged.last();last.end=qMax(last.end,r.end);last.primary|=r.primary;}else merged.append(r);}
        if(merged.size()<32){
            clearCursors();all.clear();QList<QTextCursor> cursors;int index=0;
            for(auto r:merged){QTextCursor c(document());c.setPosition(r.start);c.setPosition(r.end,QTextCursor::KeepAnchor);if(r.primary)index=cursors.size();cursors.append(c);}
            primary.beginEditBlock();for(int i=cursors.size()-1;i>=0;--i)cursors[i].insertText(value);primary.endEditBlock();
            primary=cursors.takeAt(index);extra=cursors;setTextCursor(primary);paintCursors();return;
        }
        auto original=toPlainText();QString result;int first=merged.first().start,last=merged.last().end,at=first;
        QList<int> positions;int primaryIndex=0,delta=0;
        for(auto r:merged){positions.append(r.start+delta+value.size());if(r.primary)primaryIndex=positions.size()-1;delta+=value.size()-(r.end-r.start);}
        if(merged.size()>=128&&!original.contains(QChar(0))&&!value.contains(QChar(0))){
            QList<int> offsets;for(auto r:merged){offsets.append(r.start-first);offsets.append(r.end-first);}
            auto segment=original.mid(first,last-first).toUtf8();auto replacement=value.toUtf8();
            result=QString::fromUtf8(take(rope_replace_batch(segment.constData(),offsets.constData(),merged.size(),replacement.constData())));
        }else{
            result.reserve(last-first+delta);
            for(auto r:merged){result+=QStringView(original).mid(at,r.start-at);result+=value;at=r.end;}
        }
        clearCursors();all.clear();primary=QTextCursor(document());primary.setPosition(first);primary.setPosition(last,QTextCursor::KeepAnchor);
        if(last-first>262144&&merged.size()>128){int pos=primary.position();primary=QTextCursor();replaceDocument(original.left(first)+result+original.mid(last),pos);}
        else{primary.beginEditBlock();primary.insertText(result);primary.endEditBlock();}
        for(int i=0;i<positions.size();++i){QTextCursor c(document());c.setPosition(positions[i]);if(i==primaryIndex)setTextCursor(c);else extra.append(c);}
        paintCursors();
    }
    void deleteAll(bool backwards,bool word){
        auto all=extra;all.prepend(textCursor());
        for(auto &c:all)if(!c.hasSelection())c.movePosition(backwards?(word?QTextCursor::PreviousWord:QTextCursor::PreviousCharacter):(word?QTextCursor::NextWord:QTextCursor::NextCharacter),QTextCursor::KeepAnchor);
        selectMatches(all);insertAll("");
    }
    static QString expandReplacement(const QString &value,const QRegularExpressionMatch &match){
        QString out;
        for(int i=0;i<value.size();++i){
            auto ch=value[i];
            if((ch=='$'||ch=='\\')&&i+1<value.size()&&value[i+1].isDigit()){
                int j=i+1;while(j<value.size()&&value[j].isDigit())++j;
                bool ok;int n=value.mid(i+1,j-i-1).toInt(&ok);
                if(ok&&n<=match.lastCapturedIndex()){out+=match.captured(n);i=j-1;continue;}
            }
            out+=ch;
        }
        return out;
    }
    int replaceAll(const QRegularExpression &re,const QString &value,bool captures){
        if(isReadOnly())return 0;
        if(!re.isValid()||re.pattern().isEmpty())return 0;
        QElapsedTimer phase;phase.start();auto text=toPlainText();auto it=re.globalMatch(text);QString result;result.reserve(text.size());int at=0,count=0;
        while(it.hasNext()){auto m=it.next();result+=QStringView(text).mid(at,m.capturedStart()-at);result+=captures?expandReplacement(value,m):value;at=m.capturedEnd();++count;}
        if(!count)return 0;
        result+=QStringView(text).mid(at);if(qEnvironmentVariableIsSet("MYTED_BENCH"))fprintf(stderr,"regex assembly ms %lld\n",(long long)phase.elapsed());clearCursors();auto c=textCursor();int pos=c.position();
        if(count>4096&&text.size()>262144){
            replaceDocument(result,pos);return count;
        }
        c.beginEditBlock();c.select(QTextCursor::Document);c.insertText(result);
        c.endEditBlock();c.setPosition(qMin(pos,int(result.size())));setTextCursor(c);return count;
    }
    void clearCursors(){extra.clear();paintCursors();}
    void suggest() {
        auto c = textCursor(); c.select(QTextCursor::WordUnderCursor);
        auto prefix = c.selectedText();
        auto data = QJsonDocument::fromJson(take(complete(toPlainText().toUtf8().constData(), prefix.toUtf8().constData()))).array();
        QStringList list; for (auto v : data) list << v.toString();
        words->setStringList(list); completer->setCompletionPrefix(prefix);
        if (list.isEmpty()) { completer->popup()->hide(); return; }
        auto r = cursorRect(); r.setWidth(240); completer->complete(r);
    }
protected:
    void wheelEvent(QWheelEvent *e) override {
        if(pageScroll&&!(e->modifiers()&Qt::ControlModifier)){
            auto *bar=verticalScrollBar();bool down=e->angleDelta().y()<0;
            if((down&&bar->value()==bar->maximum())||(!down&&e->angleDelta().y()>0&&bar->value()==bar->minimum())){pageScroll(down);e->accept();return;}
        }
        QPlainTextEdit::wheelEvent(e);
    }
    void dragEnterEvent(QDragEnterEvent *e) override {if(e->mimeData()->hasUrls()){e->acceptProposedAction();return;}QPlainTextEdit::dragEnterEvent(e);}
    void dragMoveEvent(QDragMoveEvent *e) override {if(e->mimeData()->hasUrls()){e->acceptProposedAction();return;}QPlainTextEdit::dragMoveEvent(e);}
    void dropEvent(QDropEvent *e) override {if(e->mimeData()->hasUrls()&&fileDrop){fileDrop(e->mimeData()->urls());e->acceptProposedAction();return;}QPlainTextEdit::dropEvent(e);}
    bool multiDrag=false;int dragAnchor=0;
    void mousePressEvent(QMouseEvent *e) override {
        if (e->button()==Qt::LeftButton && (e->modifiers() & (Qt::AltModifier|Qt::ControlModifier))) {
            auto c=cursorForPosition(e->position().toPoint());dragAnchor=c.position();multiDrag=true;
            auto hit=[&](QTextCursor x){return c.position()>=x.selectionStart()&&c.position()<=x.selectionEnd();};
            if(hit(textCursor())&&!extra.isEmpty()){setTextCursor(extra.takeFirst());multiDrag=false;}
            else {auto it=std::find_if(extra.begin(),extra.end(),hit);if(it==extra.end()){if(!hit(textCursor()))extra.append(c);else multiDrag=false;}else{extra.erase(it);multiDrag=false;}}
            paintCursors(); return;
        }
        extra.clear(); paintCursors(); QPlainTextEdit::mousePressEvent(e);
    }
    void mouseMoveEvent(QMouseEvent *e) override {if(multiDrag&&!extra.isEmpty()){auto c=cursorForPosition(e->position().toPoint());int end=c.position();c.setPosition(dragAnchor);c.setPosition(end,QTextCursor::KeepAnchor);extra.last()=c;paintCursors();return;}QPlainTextEdit::mouseMoveEvent(e);}
    void mouseReleaseEvent(QMouseEvent *e) override {if(multiDrag){multiDrag=false;return;}QPlainTextEdit::mouseReleaseEvent(e);}
    void inputMethodEvent(QInputMethodEvent *e) override {
        if(!extra.isEmpty()&&!e->commitString().isEmpty()&&e->replacementLength()==0&&e->replacementStart()==0){insertAll(e->commitString());e->accept();return;}
        QPlainTextEdit::inputMethodEvent(e);
    }
    void keyPressEvent(QKeyEvent *e) override {
        if(e->matches(QKeySequence::Undo)){undo();return;}if(e->matches(QKeySequence::Redo)){redo();return;}
        if (completer->popup()->isVisible() && (e->key()==Qt::Key_Return || e->key()==Qt::Key_Enter || e->key()==Qt::Key_Tab || e->key()==Qt::Key_Escape)) { e->ignore(); return; }
        if (e->key()==Qt::Key_Escape) { extra.clear(); paintCursors(); return; }
        if (e->key()==Qt::Key_Space && e->modifiers()==Qt::ControlModifier) { suggest(); return; }
        if(e->matches(QKeySequence::Copy)||e->matches(QKeySequence::Cut)){
            bool cut=e->matches(QKeySequence::Cut)&&!isReadOnly();
            auto primary=textCursor();auto all=extra;all.append(primary);
            bool lineMode=std::all_of(all.begin(),all.end(),[](auto c){return !c.hasSelection();});
            if(lineMode){
                QSet<int> seen;QList<QTextCursor> lines;
                for(auto c:all){auto block=c.block();if(seen.contains(block.position()))continue;seen.insert(block.position());c.setPosition(block.position());c.setPosition(block.position()+block.length()-1,QTextCursor::KeepAnchor);if(block.next().isValid())c.movePosition(QTextCursor::NextCharacter,QTextCursor::KeepAnchor);lines.append(c);}
                std::sort(lines.begin(),lines.end(),[](auto a,auto b){return a.selectionStart()<b.selectionStart();});
                QString text;for(auto c:lines){auto part=c.selectedText().replace(QChar::ParagraphSeparator,'\n');text+=part;if(!part.endsWith('\n'))text+='\n';}
                QApplication::clipboard()->setText(text);
                if(cut){
                    // Final line has no trailing newline: remove its preceding separator instead.
                    if(!lines.isEmpty()&&lines.last().selectionEnd()==document()->characterCount()-1&&document()->findBlock(lines.last().selectionStart()).next().isValid()==false){
                        auto &last=lines.last();int start=last.selectionStart();if(start>0){last.setPosition(last.selectionEnd());last.setPosition(start-1,QTextCursor::KeepAnchor);}
                    }
                    selectMatches(lines);insertAll("");
                }
                return;
            }
            std::sort(all.begin(),all.end(),[](auto a,auto b){return a.selectionStart()<b.selectionStart();});
            QStringList parts;for(auto c:all)if(c.hasSelection())parts<<c.selectedText().replace(QChar::ParagraphSeparator,'\n');
            QApplication::clipboard()->setText(parts.join('\n'));if(cut)insertAll("");return;
        }
        if(!extra.isEmpty()) {
            if(e->matches(QKeySequence::Paste)){pasteAll();return;}
            auto k=e->key();bool ctrl=e->modifiers()&Qt::ControlModifier;auto mode=e->modifiers()&Qt::ShiftModifier?QTextCursor::KeepAnchor:QTextCursor::MoveAnchor;
            QTextCursor::MoveOperation move=QTextCursor::NoMove;
            if(k==Qt::Key_Left)move=ctrl?QTextCursor::PreviousWord:QTextCursor::Left;
            if(k==Qt::Key_Right)move=ctrl?QTextCursor::NextWord:QTextCursor::Right;
            if(k==Qt::Key_Up)move=QTextCursor::Up;
            if(k==Qt::Key_Down)move=QTextCursor::Down;
            if(k==Qt::Key_PageUp||k==Qt::Key_PageDown){int lines=qMax(1,viewport()->height()/fontMetrics().height());each([&](auto &c){c.movePosition(k==Qt::Key_PageUp?QTextCursor::Up:QTextCursor::Down,mode,lines);});return;}
            if(k==Qt::Key_Home)move=ctrl?QTextCursor::Start:QTextCursor::StartOfLine;
            if(k==Qt::Key_End)move=ctrl?QTextCursor::End:QTextCursor::EndOfLine;
            if(move!=QTextCursor::NoMove){each([&](auto &c){if(c.hasSelection()&&mode==QTextCursor::MoveAnchor&&(k==Qt::Key_Left||k==Qt::Key_Right))c.setPosition(k==Qt::Key_Left?c.selectionStart():c.selectionEnd());else c.movePosition(move,mode);});return;}
            if(k==Qt::Key_Backspace||k==Qt::Key_Delete||(!ctrl&&!(e->modifiers()&(Qt::AltModifier|Qt::MetaModifier))&&!e->text().isEmpty())){
                if(k!=Qt::Key_Backspace&&k!=Qt::Key_Delete){insertAll(k==Qt::Key_Return||k==Qt::Key_Enter?QString("\n"):e->text());return;}
                deleteAll(k==Qt::Key_Backspace,ctrl);return;
            }
            if(k==Qt::Key_Control||k==Qt::Key_Shift||k==Qt::Key_Alt||k==Qt::Key_Meta)return;
            if(k==Qt::Key_Tab){insertAll("\t");return;}
            if(k==Qt::Key_Backtab){if(!isReadOnly())each([](auto &c){auto b=c.block();c.setPosition(b.position());if(b.text().startsWith('\t'))c.deleteChar();else for(int i=0;i<4&&c.block().text().startsWith(' ');++i)c.deleteChar();});return;}
            e->ignore();return;
        }
        QPlainTextEdit::keyPressEvent(e);
    }
};

class MenuBar : public QMenuBar {
protected:
    void mousePressEvent(QMouseEvent *e) override {
        if(e->button()==Qt::LeftButton && !actionAt(e->position().toPoint())) {
            if(window()->windowHandle()) window()->windowHandle()->startSystemMove();
            return;
        }
        QMenuBar::mousePressEvent(e);
    }
    void mouseDoubleClickEvent(QMouseEvent *e) override {
        if(!actionAt(e->position().toPoint())) {
            if(window()->isMaximized()) window()->showNormal(); else window()->showMaximized();
        } else QMenuBar::mouseDoubleClickEvent(e);
    }
};
class Window : public QMainWindow {
    QStackedWidget *stack = new QStackedWidget;
    struct Doc { Editor *editor; QString path; QString name; QString encoding; QString newline; QByteArray baseline; qint64 largeSize=0,offset=0,pageEnd=0; QList<qint64> pageHistory={}; QByteArray pageOriginal={}; QDateTime mappedModified={}; QJsonObject pageHistories={}; };
    QList<Doc> docs;
    QTabBar *tabs = new QTabBar;
    bool altPressed=false;
    bool menuVisible=false;
    QString lastFind;
    bool lastRegex=false,lastCase=false,lastWhole=false;
    bool systemTitle=false;
    bool lineNumbers=true;
    bool wrap=true;
    int fontSize=10;
    QWidget *controls=nullptr;
    QAction *titleAction=nullptr;
    QAction *numbersAction=nullptr;
    QLabel *status = new QLabel;
    QTimer timer;
    bool dark = true;
    bool restoring = false;
    int serial = 1;
    QHash<Editor*,int> wordCounts;
    QStringList closedPaths;
    QJsonArray archived;
    static constexpr int Keep=1001;
    QJsonObject snapshot(const Doc &d){if(d.largeSize)return {{"path",d.path},{"name",d.name},{"large",true},{"offset",QString::number(d.offset)},{"dirty",d.editor->document()->isModified()},{"text",d.editor->document()->isModified()?d.editor->toPlainText():QString()},{"original",QString::fromLatin1(d.pageOriginal.toBase64())},{"pages",d.pageHistories},{"history",d.editor->historyJson()},{"syntax",d.editor->highlight->overrideLanguage}};return {{"path",d.path},{"name",d.name},{"text",d.editor->toPlainText()},{"dirty",d.editor->document()->isModified()},{"cursor",d.editor->textCursor().position()},{"encoding",d.encoding},{"newline",d.newline},{"baseline",QString::fromLatin1(d.baseline.toHex())},{"history",d.editor->historyJson()},{"syntax",d.editor->highlight->overrideLanguage}};}
    void reopenArchived(int i){auto o=archived.at(i).toObject();archived.removeAt(i);if(o["large"].toBool()){restoreMapped(o);persist();return;}add(o["path"].toString(),o["text"].toString(),o["name"].toString(),o["dirty"].toBool(),o["cursor"].toInt(),o["encoding"].toString("UTF-8"),o["newline"].toString("LF"),QByteArray::fromHex(o["baseline"].toString().toLatin1()));current().editor->loadHistory(o["history"].toObject());current().editor->highlight->overrideLanguage=o["syntax"].toString();current().editor->highlight->refresh();persist();}
    Doc &current() { return docs[stack->currentIndex()]; }
    void updateUi() {
        if(searchTimer&&searchPanel->isVisible())searchTimer->start(100);
        if (docs.isEmpty()) return;
        auto &d = current(); auto c = d.editor->textCursor();
        setWindowTitle(d.name + (d.editor->document()->isModified() ? " *" : "") + " - MyTed");
        int col=c.positionInBlock()+1;if(col<65536){QTextBoundaryFinder boundaries(QTextBoundaryFinder::Grapheme,c.block().text().left(c.positionInBlock()));col=1;while(boundaries.toNextBoundary()!=-1)++col;}
        status->setText(QString("Ln %1, Col %2   |   %3 words   |   %4").arg(c.blockNumber()+1).arg(col).arg(wordCounts.value(d.editor)).arg(d.encoding)+(c.hasSelection()?QString("   |   %1 selected").arg(c.selectionEnd()-c.selectionStart()):QString())+"   |   "+d.newline+"   |   "+d.editor->highlight->language);
        if(d.largeSize)status->setText(QString(d.editor->isReadOnly()?"Read-only | Bytes":"Editing page | Bytes") + QString(" %1–%2 / %3 | Ctrl+PgUp/PgDown") .arg(d.offset).arg(d.pageEnd).arg(d.largeSize));

        for(int i=0;i<docs.size();++i){
            auto &doc=docs[i];tabs->setTabText(i,doc.name+(doc.editor->document()->isModified()?"  *":""));
            if(!tabs->tabButton(i,QTabBar::RightSide)){
                auto *close=new QToolButton;close->setText("x");close->setFixedSize(18,18);close->setAutoRaise(true);
                tabs->setTabButton(i,QTabBar::RightSide,close);
                connect(close,&QToolButton::clicked,this,[this,close]{for(int j=0;j<tabs->count();++j)if(tabs->tabButton(j,QTabBar::RightSide)==close){emit tabs->tabCloseRequested(j);break;}});
            }
            tabs->setTabToolTip(i,doc.path.isEmpty()?doc.name:doc.path);
        }
        QSignalBlocker block(tabs);tabs->setCurrentIndex(stack->currentIndex());
    }
    void schedule() { if (!restoring&&!timer.isActive()) timer.start(250); }
    bool persist() {
        QJsonArray arr;
        for(auto &d:docs)arr.append(snapshot(d));
        auto data = QJsonDocument(QJsonObject{{"documents",arr},{"archived",archived},{"active",stack->currentIndex()},{"dark",dark},{"serial",serial},{"systemTitle",systemTitle},{"lineNumbers",lineNumbers},{"wrap",wrap},{"fontSize",fontSize}}).toJson(QJsonDocument::Compact);
        bool ok = session_save(data.constData()); if (!ok) status->setText("Recovery save failed"); return ok;
    }
    void add(QString path={}, QString text={}, QString name={}, bool dirty=false, int pos=0, QString encoding="UTF-8", QString newline="LF", QByteArray baseline={}) {
        auto *e = new Editor;e->fileDrop=[this](const QList<QUrl>& urls){for(auto url:urls)if(url.isLocalFile()&&QFileInfo(url.toLocalFile()).isFile())openPath(url.toLocalFile());}; e->highlight->path=path.isEmpty()?name:path; e->highlight->dark=dark;e->highlight->changed=[this]{updateUi();};
        e->setLineWrapMode(wrap&&text.size()<=8*1024*1024?QPlainTextEdit::WidgetWidth:QPlainTextEdit::NoWrap);
        e->setPlainText(text); e->document()->setModified(dirty);
        auto c=e->textCursor(); c.setPosition(qBound(0,pos,e->document()->characterCount()-1)); e->setTextCursor(c);
        if (name.isEmpty()) name=path.isEmpty()?QString("Untitled %1").arg(serial++):QFileInfo(path).fileName();
        auto font=e->font();font.setPointSize(fontSize);e->setFont(font);e->showNumbers(lineNumbers);docs.append({e,path,name,encoding,newline,baseline}); stack->addWidget(e); {QSignalBlocker block(tabs);tabs->addTab(name);} stack->setCurrentWidget(e);
        auto count=[this,e]{int n=0;bool inWord=false;for(auto ch:e->toPlainText()){if(ch.isSpace())inWord=false;else if(!inWord){++n;inWord=true;}}wordCounts[e]=n;};count();
        auto *countTimer=new QTimer(e);countTimer->setSingleShot(true);connect(countTimer,&QTimer::timeout,e,[this,e,count]{if(!wordCounts.contains(e))return;count();updateUi();});
        connect(e,&QPlainTextEdit::textChanged,this,[this,countTimer]{countTimer->start(150);updateUi();schedule();});
        connect(e,&QPlainTextEdit::cursorPositionChanged,this,[this]{updateUi();schedule();});
        e->setFocus(); updateUi(); schedule();
    }
    void open() {openPath(QFileDialog::getOpenFileName(this,"Open text file"));}
    static constexpr qint64 pageBytes=256*1024,largeThreshold=32*1024*1024;
    bool loadPage(Doc &d,qint64 offset){
        if(d.editor->document()->isModified()){status->setText("Save or discard page edits before navigating");return false;}
        if(!d.pageOriginal.isEmpty()){
            auto history=d.editor->historyJson();if(history["nodes"].toArray().size()>1)d.pageHistories[QString::number(d.offset)]=QJsonObject{{"hash",QString::fromLatin1(QCryptographicHash::hash(d.pageOriginal,QCryptographicHash::Sha256).toHex())},{"history",history}};
        }
        quint64 start=0,size=0;size_t len=0;auto *data=large_page(d.path.toUtf8().constData(),qMax(qint64(0),offset),&start,&size,&len);if(!data)return false;
        QByteArray bytes(data,len);free_bytes(data,len);d.largeSize=size;offset=start;d.pageEnd=start+len;d.pageOriginal=bytes;d.mappedModified=QFileInfo(d.path).lastModified();
        d.offset=offset;d.editor->clearCursors();d.editor->setPlainText(QString::fromUtf8(bytes));auto cached=d.pageHistories.value(QString::number(offset)).toObject();if(cached["hash"].toString()==QString::fromLatin1(QCryptographicHash::hash(bytes,QCryptographicHash::Sha256).toHex()))d.editor->loadHistory(cached["history"].toObject());else d.pageHistories.remove(QString::number(offset));d.editor->document()->setModified(false);d.editor->setReadOnly(true);updateUi();schedule();return true;
    }
    void openLarge(QString path,qint64 offset=0){
        add(path,{},QFileInfo(path).fileName(),false,0,"Paged UTF-8","Read-only");
        auto &d=current();d.largeSize=QFileInfo(path).size();d.editor->setReadOnly(true);auto *editor=d.editor;editor->pageScroll=[this,editor](bool down){for(auto &doc:docs)if(doc.editor==editor){if(down&&doc.pageEnd<doc.largeSize){doc.pageHistory.append(doc.offset);loadPage(doc,doc.pageEnd);}else if(!down&&doc.offset>0){loadPage(doc,doc.pageHistory.isEmpty()?qMax(qint64(0),doc.offset-pageBytes):doc.pageHistory.takeLast());editor->verticalScrollBar()->setValue(editor->verticalScrollBar()->maximum());}break;}};if(!loadPage(d,offset))status->setText("Unable to read large file");
    }
    void openPath(QString path) {
        if(path.isEmpty())return;
        auto canonical=QFileInfo(path).canonicalFilePath();if(!canonical.isEmpty())path=canonical;
        for(int i=0;i<docs.size();++i) if(docs[i].path==path){stack->setCurrentIndex(i);updateUi();schedule();return;}
        for(int i=0;i<archived.size();++i)if(archived.at(i).toObject()["path"].toString()==path){reopenArchived(i);return;}
        QFile f(path); if(!f.open(QIODevice::ReadOnly)){QMessageBox::warning(this,"Open",f.errorString());return;}
        if(f.size()>largeThreshold){f.close();openLarge(path);return;}
        auto bytes=f.readAll();QString text,encoding,newline;
        if(f.error()!=QFileDevice::NoError||!decodeText(bytes,text,encoding,newline)){QMessageBox::warning(this,"Open","Invalid Unicode, binary data or unsupported file encoding. File was not opened.");return;}
        add(path,text,{},false,0,encoding,newline,QCryptographicHash::hash(bytes,QCryptographicHash::Sha256));
    }
    bool saveMapped(Doc &d){
        if(!d.editor->document()->isModified())return true;
        if(QFileInfo(d.path).lastModified()!=d.mappedModified){status->setText("File changed on disk; page not saved");return false;}
        auto replacement=encodeText(d.editor->toPlainText(),"UTF-8",d.newline);
        if(!large_replace(d.path.toUtf8().constData(),d.largeSize,d.offset,d.pageOriginal.constData(),d.pageOriginal.size(),replacement.constData(),replacement.size())){status->setText("Large file save failed or file changed on disk");return false;}
        if(replacement.size()!=d.pageOriginal.size()){
            QJsonObject shifted;auto delta=replacement.size()-d.pageOriginal.size();
            for(auto key:d.pageHistories.keys()){auto at=key.toLongLong();if(at>=d.pageEnd)shifted[QString::number(at+delta)]=d.pageHistories[key];else if(at<=d.offset)shifted[key]=d.pageHistories[key];}d.pageHistories=shifted;d.pageHistory.clear();
        }
        d.editor->markSaved();d.editor->setReadOnly(true);d.largeSize=QFileInfo(d.path).size();d.pageEnd=d.offset+replacement.size();d.pageOriginal=replacement;d.mappedModified=QFileInfo(d.path).lastModified();persist();updateUi();return true;
    }
    void restoreMapped(const QJsonObject &o){
        auto path=o["path"].toString();
        if(QFileInfo(path).isFile()){
            openLarge(path,o["offset"].toString().toLongLong());auto &d=current();d.pageHistories=o["pages"].toObject();d.editor->highlight->overrideLanguage=o["syntax"].toString();d.editor->highlight->refresh();
            if(!o["dirty"].toBool()){if(d.pageOriginal==QByteArray::fromBase64(o["original"].toString().toLatin1()))d.editor->loadHistory(o["history"].toObject());return;}
            if(d.pageOriginal==QByteArray::fromBase64(o["original"].toString().toLatin1())&&enablePageEdit(d)){d.editor->setPlainText(o["text"].toString());d.editor->loadHistory(o["history"].toObject());d.editor->document()->setModified(true);return;}
        }
        if(o["dirty"].toBool())add({},o["text"].toString(),o["name"].toString()+" (recovered page)",true);
    }
    bool enablePageEdit(Doc &d){
        if(!d.largeSize)return false;
        QString decoded,encoding,newline;if(!decodeText(d.pageOriginal,decoded,encoding,newline)||encoding!="UTF-8"||newline=="Mixed"||decoded.toUtf8()!=d.pageOriginal||QString(decoded).replace("\r\n","\n").replace('\r','\n')!=d.editor->toPlainText()){status->setText("Page editing requires valid UTF-8 and consistent line endings");return false;}
        d.newline=newline;d.editor->setReadOnly(false);updateUi();return true;
    }
    bool save(bool as=false) {
        auto &d=current();if(d.largeSize){if(as){status->setText("Save As is unavailable for mapped files");return false;}return saveMapped(d);} auto path=d.path;
        if(as||path.isEmpty()) path=QFileDialog::getSaveFileName(this,"Save text file",path);
        if(path.isEmpty()) return false;
        auto canonical=QFileInfo(path).canonicalFilePath();if(!canonical.isEmpty())path=canonical;else path=QFileInfo(path).absoluteFilePath();
        for(auto &other:docs)if(&other!=&d&&!other.path.isEmpty()&&QFileInfo(other.path).absoluteFilePath()==QFileInfo(path).absoluteFilePath()){QMessageBox::warning(this,"Save","This file is already open in another tab.");return false;}
        if(path==d.path&&fingerprint(path)!=d.baseline){
            if(QMessageBox::warning(this,"File changed","The file on disk has changed or was removed. Overwrite it with this document?",QMessageBox::Yes|QMessageBox::Cancel,QMessageBox::Cancel)!=QMessageBox::Yes)return false;
        }
        if(d.newline=="Mixed"){
            if(!d.editor->document()->isModified()&&path==d.path)return true;
            if(QMessageBox::question(this,"Mixed line endings","Normalize mixed line endings to LF when saving?",QMessageBox::Yes|QMessageBox::Cancel,QMessageBox::Cancel)!=QMessageBox::Yes)return false;
        }
        QSaveFile f(path);auto bytes=encodeText(d.editor->toPlainText(),d.encoding,d.newline);
        if(!f.open(QIODevice::WriteOnly)||f.write(bytes)!=bytes.size()||!f.commit()){QMessageBox::warning(this,"Save",f.errorString());return false;}
        if(d.newline=="Mixed")d.newline="LF";
        d.baseline=QCryptographicHash::hash(bytes,QCryptographicHash::Sha256);d.path=path;d.name=QFileInfo(path).fileName();d.editor->highlight->path=path;d.editor->highlight->refresh();d.editor->markSaved();updateUi();persist();return true;
    }
    int confirmClose(bool preview=false,int testAnswer=0) {
        QDialog dialog(this);dialog.setWindowTitle("Close document");dialog.setWindowFlags(Qt::Dialog|Qt::FramelessWindowHint);
        auto *layout=new QVBoxLayout(&dialog);layout->setContentsMargins(14,12,14,12);layout->setSpacing(9);
        auto *label=new QLabel("Save changes before closing?");layout->addWidget(label);
        auto *name=new QLabel(current().name);name->setTextFormat(Qt::PlainText);name->setMaximumWidth(300);name->setWordWrap(false);name->setText(name->fontMetrics().elidedText(current().name,Qt::ElideMiddle,290));layout->addWidget(name);
        auto *row=new QHBoxLayout;row->setSpacing(6);row->addStretch();
        for(auto pair:{std::pair{"Cancel",int(QMessageBox::Cancel)},std::pair{"Discard",int(QMessageBox::Discard)},std::pair{"Keep",Keep},std::pair{"Save",int(QMessageBox::Save)}}){
            auto *button=new QPushButton(pair.first);button->setFixedSize(76,28);row->addWidget(button);
            if(pair.second==QMessageBox::Save)button->setDefault(true);
            if(testAnswer==pair.second)QTimer::singleShot(0,button,&QPushButton::click);
            connect(button,&QPushButton::clicked,&dialog,[&dialog,pair]{dialog.done(pair.second);});
        }
        layout->addLayout(row);dialog.setFixedWidth(360);dialog.adjustSize();dialog.setFixedHeight(dialog.sizeHint().height());
        if(preview){dialog.show();QApplication::processEvents();dialog.grab().save(qEnvironmentVariable("MYTED_DIALOG_SCREENSHOT"));return dialog.width()==360&&dialog.height()<160?1:0;}
        return dialog.exec();
    }
    bool renameScratch(int index,QString name){
        if(index<0||index>=docs.size()||!docs[index].path.isEmpty())return false;
        name=name.trimmed();if(name.isEmpty()||name.contains('\n')||name.contains('\r'))return false;
        auto old=docs[index].name;docs[index].name=name;docs[index].editor->highlight->path=name;docs[index].editor->highlight->refresh();updateUi();
        if(!persist()){docs[index].name=old;updateUi();return false;}return true;
    }
    void beginRename(int index){
        if(index<0||index>=docs.size()||!docs[index].path.isEmpty())return;
        auto *editor=docs[index].editor;auto *field=new QLineEdit(docs[index].name,tabs);field->setMaxLength(256);field->setGeometry(tabs->tabRect(index).adjusted(2,1,-20,-1));field->show();field->setFocus();field->selectAll();
        auto *cancel=new QShortcut(QKeySequence(Qt::Key_Escape),field);cancel->setContext(Qt::WidgetShortcut);connect(cancel,&QShortcut::activated,field,&QWidget::deleteLater);
        connect(field,&QLineEdit::returnPressed,this,[this,field,editor]{for(int i=0;i<docs.size();++i)if(docs[i].editor==editor){renameScratch(i,field->text());break;}field->deleteLater();});
        connect(field,&QLineEdit::editingFinished,field,&QWidget::deleteLater);
    }
    void closeDoc(int testAnswer=0) {
        bool keep=current().path.isEmpty();
        if(!keep&&current().editor->document()->isModified()){
            auto answer=confirmClose(false,testAnswer);
            if(answer!=Keep&&answer!=QMessageBox::Save&&answer!=QMessageBox::Discard)return;
            if(answer==QMessageBox::Save&&!save())return;
            keep=answer==Keep;
        }
        if(keep){archived.append(snapshot(current()));if(!persist()){archived.removeLast();return;}}
        int i=stack->currentIndex(); auto d=docs.takeAt(i);if(!d.path.isEmpty()){closedPaths.removeAll(d.path);closedPaths.append(d.path);if(closedPaths.size()>20)closedPaths.removeFirst();} stack->removeWidget(d.editor);{QSignalBlocker block(tabs);tabs->removeTab(i);}wordCounts.remove(d.editor);d.editor->deleteLater();
        if(docs.isEmpty()) add();
        updateUi();persist();
    }
    QRegularExpression searchPattern(QString text,bool regex,bool sensitive,bool whole){
        auto p=regex?text:QRegularExpression::escape(text);if(whole&&!p.isEmpty())p="\\b(?:"+p+")\\b";
        return QRegularExpression(p,QRegularExpression::UseUnicodePropertiesOption|QRegularExpression::MultilineOption|(sensitive?QRegularExpression::NoPatternOption:QRegularExpression::CaseInsensitiveOption));
    }
    bool findLarge(const QString &needle,bool /*sensitive*/,bool backwards=false){
        auto &d=current();if(!d.largeSize||needle.isEmpty())return false;
        auto path=d.path;QPointer<Editor> editor=d.editor;auto query=needle.toUtf8();auto c=editor->textCursor();
        auto prefix=editor->toPlainText().left(backwards?c.selectionStart():c.selectionEnd());if(d.pageOriginal.contains("\r\n"))prefix.replace("\n","\r\n");else if(d.pageOriginal.contains('\r')&&!d.pageOriginal.contains('\n'))prefix.replace('\n','\r');
        qint64 origin=d.offset+prefix.toUtf8().size();
        QProgressDialog progress("Searching large file...","Cancel",0,100,this);progress.setWindowModality(Qt::ApplicationModal);progress.setMinimumDuration(400);progress.setAutoClose(false);progress.setAutoReset(false);
        auto callback=[](void *ctx,quint64 done,quint64 total)->bool{if(qEnvironmentVariableIsSet("MYTED_LARGE_SMOKE"))return true;auto *p=static_cast<QProgressDialog*>(ctx);p->setValue(total?int(100.0*done/total):0);QApplication::processEvents();return !p->wasCanceled();};
        auto found=large_search(path.toUtf8().constData(),query.constData(),query.size(),origin,backwards,callback,&progress);
        if(found<0||!editor)return false;
        for(auto &doc:docs)if(doc.editor==editor&&doc.path==path){if(!loadPage(doc,found))return false;auto cursor=editor->textCursor();cursor.setPosition(0);cursor.setPosition(qMin(int(needle.size()),editor->document()->characterCount()-1),QTextCursor::KeepAnchor);editor->setTextCursor(cursor);return true;}
        return false;
    }
    void findAgain(bool backwards){
        if(lastFind.isEmpty()){findReplace();return;}
        if(current().largeSize){if(!findLarge(lastFind,true,backwards))status->setText("No further match");return;}
        auto *e=current().editor;auto re=searchPattern(lastFind,lastRegex,lastCase,lastWhole);if(!re.isValid())return;
        auto text=e->toPlainText();auto it=re.globalMatch(text);auto cursor=e->textCursor();int start=-1,end=-1,first=-1,firstEnd=-1,last=-1,lastEnd=-1;
        while(it.hasNext()){auto m=it.next();int a=m.capturedStart(),b=m.capturedEnd();if(first<0){first=a;firstEnd=b;}last=a;lastEnd=b;
            if(backwards){if(b<=cursor.selectionStart()&&!(a==b&&a==cursor.position())){start=a;end=b;}}
            else if(start<0&&a>=cursor.selectionEnd()&&!(a==b&&a==cursor.position())){start=a;end=b;}
        }
        if(start<0){start=backwards?last:first;end=backwards?lastEnd:firstEnd;}
        if(start<0)return;
        e->clearCursors();cursor.setPosition(start);cursor.setPosition(end,QTextCursor::KeepAnchor);e->setTextCursor(cursor);
    }
    QGraphicsView *historyGraph=nullptr;
    QWidget *searchPanel=nullptr,*replaceRow=nullptr;
    QLineEdit *findField=nullptr,*replaceField=nullptr;
    QLabel *searchMessage=nullptr;
    QCheckBox *regexBox=nullptr,*caseBox=nullptr,*wholeBox=nullptr;
    QTimer *searchTimer=nullptr;
    QPushButton *selectButton=nullptr;
    void closeSearch(){searchPanel->hide();current().editor->setFocus();}
    void syncSearch(){lastFind=findField->text();lastRegex=regexBox->isChecked();lastCase=caseBox->isChecked();lastWhole=wholeBox->isChecked();}
    void countSearch(){
        if(!searchPanel->isVisible()||docs.isEmpty())return;
        bool large=current().largeSize;
        for(auto *box:{regexBox,caseBox,wholeBox})box->setEnabled(!large);
        selectButton->setEnabled(!large);
        if(large){regexBox->setChecked(false);wholeBox->setChecked(false);caseBox->setChecked(true);replaceRow->hide();}
        syncSearch();if(large){searchMessage->setText("Whole-file literal search");return;}
        auto re=searchPattern(lastFind,lastRegex,lastCase,lastWhole);if(!re.isValid()){searchMessage->setText(re.errorString());return;}
        int n=0;if(!lastFind.isEmpty()){auto text=current().editor->toPlainText();auto it=re.globalMatch(text);while(it.hasNext()){it.next();++n;}}
        searchMessage->setText(QString("%1 matches").arg(n));
    }
    void setupSearch(QVBoxLayout *layout){
        searchPanel=new QWidget;searchPanel->setObjectName("searchPanel");auto *outer=new QVBoxLayout(searchPanel);outer->setContentsMargins(6,4,6,4);outer->setSpacing(3);
        auto *row=new QHBoxLayout;row->setSpacing(4);outer->addLayout(row);
        auto button=[this](QHBoxLayout *r,QString name,auto fn){auto *b=new QPushButton(name);b->setFixedHeight(25);r->addWidget(b);connect(b,&QPushButton::clicked,this,fn);return b;};
        regexBox=new QCheckBox(".*");regexBox->setToolTip("Regular expression");caseBox=new QCheckBox("Aa");caseBox->setToolTip("Match case");wholeBox=new QCheckBox("Word");wholeBox->setToolTip("Whole word");
        for(auto *box:{regexBox,caseBox,wholeBox})row->addWidget(box);
        findField=new QLineEdit;findField->setPlaceholderText("Find");row->addWidget(findField,1);
        auto navigate=[this](bool backwards){syncSearch();if(!lastFind.isEmpty())findAgain(backwards);};
        button(row,"Previous",[=]{navigate(true);});button(row,"Next",[=]{navigate(false);});
        selectButton=button(row,"Find all",[this]{syncSearch();if(lastFind.isEmpty()||current().largeSize)return;auto re=searchPattern(lastFind,lastRegex,lastCase,lastWhole);if(!re.isValid())return;auto *e=current().editor;auto matches=e->matches(re);if(!matches.isEmpty()){e->selectMatches(matches);closeSearch();}});
        button(row,"×",[this]{closeSearch();});
        replaceRow=new QWidget;auto *r=new QHBoxLayout(replaceRow);r->setContentsMargins(0,0,0,0);r->setSpacing(4);outer->addWidget(replaceRow);
        replaceField=new QLineEdit;replaceField->setPlaceholderText("Replace");r->addWidget(replaceField,1);
        button(r,"Replace",[this]{syncSearch();auto *e=current().editor;if(lastFind.isEmpty()||e->isReadOnly()||current().largeSize)return;auto re=searchPattern(lastFind,lastRegex,lastCase,lastWhole);if(!re.isValid())return;auto c=e->textCursor();auto m=re.match(e->toPlainText(),c.selectionStart());if(!m.hasMatch()||m.capturedStart()!=c.selectionStart()||m.capturedEnd()!=c.selectionEnd()){findAgain(false);return;}c.insertText(lastRegex?Editor::expandReplacement(replaceField->text(),m):replaceField->text());e->setTextCursor(c);findAgain(false);countSearch();});
        button(r,"Replace all",[this]{syncSearch();auto *e=current().editor;if(lastFind.isEmpty()||e->isReadOnly()||current().largeSize)return;auto re=searchPattern(lastFind,lastRegex,lastCase,lastWhole);if(!re.isValid())return;int n=e->replaceAll(re,replaceField->text(),lastRegex);searchTimer->stop();searchMessage->setText(QString("%1 replaced").arg(n));});
        searchMessage=new QLabel;outer->addWidget(searchMessage);layout->addWidget(searchPanel);searchPanel->hide();
        searchTimer=new QTimer(searchPanel);searchTimer->setSingleShot(true);connect(searchTimer,&QTimer::timeout,this,[this]{countSearch();});
        connect(findField,&QLineEdit::textChanged,this,[this]{syncSearch();searchTimer->start(100);});
        for(auto *box:{regexBox,caseBox,wholeBox})connect(box,&QCheckBox::toggled,this,[this]{syncSearch();countSearch();});
        connect(findField,&QLineEdit::returnPressed,this,[=]{navigate(false);});
        auto *allShortcut=new QShortcut(QKeySequence("Alt+Return"),searchPanel);allShortcut->setContext(Qt::WidgetWithChildrenShortcut);connect(allShortcut,&QShortcut::activated,selectButton,&QPushButton::click);
        auto *esc=new QShortcut(QKeySequence(Qt::Key_Escape),searchPanel);esc->setContext(Qt::WidgetWithChildrenShortcut);connect(esc,&QShortcut::activated,this,[this]{closeSearch();});
    }
    void findReplace(bool replace=false){
        auto *e=current().editor;bool large=current().largeSize;
        if(!searchPanel->isVisible()&&e->textCursor().hasSelection()&&!e->textCursor().selectedText().contains(QChar::ParagraphSeparator))findField->setText(e->textCursor().selectedText());
        if(large){regexBox->setChecked(false);wholeBox->setChecked(false);caseBox->setChecked(true);}
        for(auto *box:{regexBox,caseBox,wholeBox})box->setEnabled(!large);
        selectButton->setEnabled(!large);replaceRow->setVisible(replace&&!large);searchPanel->show();countSearch();findField->setFocus();findField->selectAll();
    }
    void theme() {
        qApp->setStyle("Fusion");
        qApp->setStyleSheet(dark ? "QWidget{background:#292e34;color:#d9dce2} QPlainTextEdit{background:#303841;color:#d9dce2;selection-background-color:#526a80;padding:0px} #tabStrip{background:#454d57} QTabBar::tab{background:#454d57;color:#bac2cb;padding:4px 12px;min-width:90px;max-width:220px;height:18px;border-right:1px solid #59616b} QTabBar{background:#454d57} QTabBar::tab:selected{background:#303841;color:#f0f2f5} QTabBar::tab:hover{background:#505a65} QToolButton{border:0;background:transparent} QToolButton:hover{background:#59616b} QMenuBar{background:#202226;padding:2px} QMenuBar::item{padding:4px 9px} QMenuBar::item:selected,QMenu::item:selected{background:#383d46} QMenu{border:1px solid #41454c} QStatusBar{background:#202226;color:#9299a6;font-size:11px} QLineEdit{background:#191b1f;border:1px solid #515763;padding:5px} QPushButton{background:#353a42;padding:6px;border:1px solid #515763}" : "QPlainTextEdit{background:#ffffff;color:#26282c;padding:0px} #tabStrip{background:#e1e4e8} QTabBar::tab{background:#e1e4e8;padding:4px 12px;min-width:90px;max-width:220px;height:18px;border-right:1px solid #c8cdd3} QTabBar::tab:selected{background:#ffffff} QMenuBar::item{padding:4px 9px} QStatusBar{font-size:11px;color:#666}");
        for(auto &d:docs){d.editor->highlight->dark=dark;d.editor->highlight->refresh();d.editor->refreshGutter();}
    }
public:
    Window() {
        setWindowFlag(Qt::FramelessWindowHint);
        setMenuBar(new MenuBar);
        controls=new QWidget;auto *row=new QHBoxLayout(controls);row->setContentsMargins(0,0,0,0);row->setSpacing(0);
        for(auto label:{"-","[]","x"}) {
            auto *b=new QToolButton; b->setText(label);b->setAutoRaise(true);b->setFixedSize(32,26);row->addWidget(b);
            connect(b,&QToolButton::clicked,this,[this,label]{if(QString(label)=="-")showMinimized();else if(QString(label)=="x")close();else if(isMaximized())showNormal();else showMaximized();});
        }
        auto *body=new QWidget;auto *layout=new QVBoxLayout(body);layout->setContentsMargins(0,0,0,0);layout->setSpacing(0);
        auto *strip=new QWidget;strip->setObjectName("tabStrip");auto *bar=new QHBoxLayout(strip);bar->setContentsMargins(0,0,0,0);bar->setSpacing(0);
        tabs->setContextMenuPolicy(Qt::CustomContextMenu);
        connect(tabs,&QTabBar::customContextMenuRequested,this,[this](QPoint point){int i=tabs->tabAt(point);if(i<0||i>=docs.size()||!docs[i].path.isEmpty())return;QMenu menu(this);auto *rename=menu.addAction("Rename scratch buffer");if(menu.exec(tabs->mapToGlobal(point))==rename)beginRename(i);});
        connect(tabs,&QTabBar::tabBarDoubleClicked,this,[this](int i){beginRename(i);});
        tabs->setMovable(true);tabs->setExpanding(false);tabs->setElideMode(Qt::ElideRight);tabs->setUsesScrollButtons(true);tabs->setTabsClosable(false);tabs->setDrawBase(false);
        bar->addWidget(tabs,1);auto *plus=new QToolButton;plus->setText("+");plus->setAutoRaise(true);plus->setFixedSize(28,26);bar->addWidget(plus);bar->addWidget(controls);
        layout->addWidget(strip);layout->addWidget(stack,1);setupSearch(layout);
        connect(plus,&QToolButton::clicked,this,[this]{add();});
        connect(tabs,&QTabBar::tabMoved,this,[this](int from,int to){
            auto *active=stack->currentWidget();auto d=docs.takeAt(from);docs.insert(to,d);QSignalBlocker block(stack);stack->removeWidget(d.editor);stack->insertWidget(to,d.editor);stack->setCurrentWidget(active);updateUi();schedule();
        });
        setAcceptDrops(true);
        connect(tabs,&QTabBar::currentChanged,this,[this](int i){if(i<0||i>=docs.size())return;stack->setCurrentIndex(i);current().editor->setFocus();updateUi();schedule();});
        connect(tabs,&QTabBar::tabCloseRequested,this,[this](int i){if(i<0||i>=docs.size())return;stack->setCurrentIndex(i);updateUi();closeDoc();});
        strip->installEventFilter(this);tabs->installEventFilter(this);qApp->installEventFilter(this);
        resize(900,650);setCentralWidget(body);statusBar()->setSizeGripEnabled(true);statusBar()->addPermanentWidget(status);statusBar()->setFixedHeight(20);
        auto *file=menuBar()->addMenu("File");auto *edit=menuBar()->addMenu("Edit");auto *view=menuBar()->addMenu("View");
        auto action=[this](QMenu *m,QString name,QKeySequence key,auto fn){auto *a=m->addAction(name);a->setShortcut(key);addAction(a);connect(a,&QAction::triggered,this,fn);};
        action(file,"New",QKeySequence::New,[this]{add();});action(file,"Open...",QKeySequence::Open,[this]{open();});action(file,"Save",QKeySequence::Save,[this]{save();});action(file,"Save as...",QKeySequence::SaveAs,[this]{save(true);});action(file,"Close document",QKeySequence::Close,[this]{closeDoc();});
        auto *historyDock=new QDockWidget("Edit history",this);historyDock->setMinimumWidth(220);auto *historyTree=new QGraphicsView;historyTree->setScene(new QGraphicsScene(historyTree));historyTree->setRenderHint(QPainter::Antialiasing);historyTree->setAlignment(Qt::AlignTop|Qt::AlignLeft);historyDock->setWidget(historyTree);addDockWidget(Qt::RightDockWidgetArea,historyDock);historyDock->hide();
        action(view,"Edit history",QKeySequence("Ctrl+Shift+H"),[this,historyDock,historyTree]{if(historyDock->isVisible())historyDock->hide();else current().editor->showHistory(historyDock,historyTree);});
        historyTree->viewport()->installEventFilter(this);historyGraph=historyTree;
        auto *historyTimer=new QTimer(historyDock);historyTimer->setInterval(350);connect(historyTimer,&QTimer::timeout,this,[this,historyDock,historyTree]{if(!docs.isEmpty()){auto signature=QString::number(reinterpret_cast<quintptr>(current().editor))+":"+current().editor->historySignature();if(historyTree->property("revisionSignature").toString()!=signature){historyTree->setProperty("revisionSignature",signature);current().editor->showHistory(historyDock,historyTree);}}});connect(historyDock,&QDockWidget::visibilityChanged,historyTimer,[historyTimer](bool visible){if(visible)historyTimer->start();else historyTimer->stop();});
        connect(stack,&QStackedWidget::currentChanged,this,[this,historyDock,historyTree]{if(historyDock->isVisible()&&!docs.isEmpty())current().editor->showHistory(historyDock,historyTree);});
        auto *syntaxMenu=view->addMenu("Syntax");auto *automatic=syntaxMenu->addAction("Automatic");connect(automatic,&QAction::triggered,this,[this]{current().editor->highlight->overrideLanguage.clear();current().editor->highlight->refresh();persist();});syntaxMenu->addSeparator();
        for(auto v:QJsonDocument::fromJson(take(syntax_languages())).array()){auto name=v.toString();auto *a=syntaxMenu->addAction(name);connect(a,&QAction::triggered,this,[this,name]{current().editor->highlight->overrideLanguage=name;current().editor->highlight->refresh();persist();});}
        action(view,"Edit mapped page",QKeySequence("Ctrl+Shift+E"),[this]{enablePageEdit(current());});
        action(view,"Next file page",QKeySequence("Ctrl+PgDown"),[this]{auto &d=current();if(d.largeSize&&d.pageEnd<d.largeSize){d.pageHistory.append(d.offset);loadPage(d,d.pageEnd);}});
        action(view,"Previous file page",QKeySequence("Ctrl+PgUp"),[this]{auto &d=current();if(d.largeSize)loadPage(d,d.pageHistory.isEmpty()?qMax(qint64(0),d.offset-pageBytes):d.pageHistory.takeLast());});
        action(view,"Go to byte offset",QKeySequence("Ctrl+Shift+G"),[this]{auto &d=current();if(!d.largeSize)return;bool ok;auto value=QInputDialog::getText(this,"Go to byte","Byte offset",QLineEdit::Normal,QString::number(d.offset),&ok);if(ok){bool valid;auto n=value.toLongLong(&valid);if(valid)loadPage(d,n);}});
        action(file,"Rename scratch buffer",QKeySequence("F2"),[this]{beginRename(stack->currentIndex());});
        action(file,"Save all",QKeySequence("Ctrl+Alt+S"),[this]{auto *active=stack->currentWidget();for(int i=0;i<docs.size();++i){if(!docs[i].editor->document()->isModified())continue;stack->setCurrentIndex(i);updateUi();if(!save())break;}stack->setCurrentWidget(active);updateUi();schedule();});
        action(file,"Recover closed buffers...",QKeySequence("Ctrl+Shift+O"),[this]{QStringList names;for(auto v:archived)names<<v.toObject()["name"].toString();if(names.isEmpty())return;QDialog dialog(this);dialog.setWindowTitle("Closed buffers");auto *layout=new QVBoxLayout(&dialog);auto *list=new QListWidget;list->addItems(names);layout->addWidget(list);auto *open=new QPushButton("Reopen");layout->addWidget(open);connect(open,&QPushButton::clicked,&dialog,&QDialog::accept);connect(list,&QListWidget::itemDoubleClicked,&dialog,&QDialog::accept);if(dialog.exec()==QDialog::Accepted&&list->currentRow()>=0)reopenArchived(list->currentRow());});
        action(file,"Reopen closed file",QKeySequence("Ctrl+Shift+T"),[this]{if(!archived.isEmpty())reopenArchived(archived.size()-1);else if(!closedPaths.isEmpty())openPath(closedPaths.takeLast());});
        action(view,"Reset zoom",QKeySequence("Ctrl+0"),[this]{fontSize=10;for(auto &d:docs){auto f=d.editor->font();f.setPointSize(fontSize);d.editor->setFont(f);d.editor->showNumbers(lineNumbers);}persist();});
        action(edit,"Undo",QKeySequence::Undo,[this]{current().editor->undo();});action(edit,"Redo",QKeySequence::Redo,[this]{current().editor->redo();});action(edit,"Find / replace",QKeySequence::Find,[this]{findReplace();});action(edit,"Add next occurrence",QKeySequence("Ctrl+D"),[this]{current().editor->addNext();});action(edit,"Suggest word",QKeySequence("Ctrl+Space"),[this]{current().editor->suggest();});
        action(edit,"Find next",QKeySequence("F3"),[this]{findAgain(false);});
        action(edit,"Find previous",QKeySequence("Shift+F3"),[this]{findAgain(true);});
        action(edit,"Add cursor above",QKeySequence("Ctrl+Alt+Up"),[this]{current().editor->addVertical(false);});
        action(edit,"Add cursor below",QKeySequence("Ctrl+Alt+Down"),[this]{current().editor->addVertical(true);});
        action(edit,"Split selection into lines",QKeySequence("Ctrl+Shift+L"),[this]{current().editor->splitLines();});
        action(edit,"Select line",QKeySequence("Ctrl+L"),[this]{current().editor->selectLine();});
        action(edit,"Duplicate line or selection",QKeySequence("Ctrl+Shift+D"),[this]{current().editor->duplicate();});
        action(view,"Zoom in",QKeySequence("Ctrl++"),[this]{fontSize=qMin(40,fontSize+1);for(auto &d:docs){auto f=d.editor->font();f.setPointSize(fontSize);d.editor->setFont(f);d.editor->showNumbers(lineNumbers);}persist();});
        action(view,"Zoom out",QKeySequence("Ctrl+-"),[this]{fontSize=qMax(7,fontSize-1);for(auto &d:docs){auto f=d.editor->font();f.setPointSize(fontSize);d.editor->setFont(f);d.editor->showNumbers(lineNumbers);}persist();});
        action(edit,"Select all occurrences",QKeySequence("Alt+F3"),[this]{current().editor->selectOccurrences();});
        action(edit,"Replace",QKeySequence("Ctrl+H"),[this]{findReplace(true);});
        action(edit,"Go to line",QKeySequence("Ctrl+G"),[this]{bool ok;int n=QInputDialog::getInt(this,"Go to line","Line",current().editor->textCursor().blockNumber()+1,1,current().editor->document()->blockCount(),1,&ok);if(ok){current().editor->clearCursors();current().editor->setTextCursor(QTextCursor(current().editor->document()->findBlockByNumber(n-1)));}});
        action(edit,"Select all",QKeySequence::SelectAll,[this]{current().editor->clearCursors();current().editor->selectAll();});
        action(file,"Next document",QKeySequence("Ctrl+Tab"),[this]{stack->setCurrentIndex((stack->currentIndex()+1)%docs.size());current().editor->setFocus();updateUi();schedule();});
        action(file,"Previous document",QKeySequence("Ctrl+Shift+Tab"),[this]{stack->setCurrentIndex((stack->currentIndex()+docs.size()-1)%docs.size());current().editor->setFocus();updateUi();schedule();});
        action(view,"Toggle theme",QKeySequence(),[this]{dark=!dark;theme();persist();});action(view,"Toggle wrap",QKeySequence(),[this]{wrap=!wrap;for(auto &d:docs)d.editor->setLineWrapMode(wrap?QPlainTextEdit::WidgetWidth:QPlainTextEdit::NoWrap);persist();});
        titleAction=view->addAction("System title bar");titleAction->setCheckable(true);
        connect(titleAction,&QAction::toggled,this,[this](bool enabled){systemTitle=enabled;auto state=windowState();setWindowFlag(Qt::FramelessWindowHint,!enabled);controls->setVisible(!enabled);show();setWindowState(state);persist();});
        numbersAction=view->addAction("Line numbers");numbersAction->setCheckable(true);
        connect(numbersAction,&QAction::toggled,this,[this](bool enabled){lineNumbers=enabled;for(auto &d:docs)d.editor->showNumbers(enabled);persist();});
        timer.setSingleShot(true);connect(&timer,&QTimer::timeout,this,[this]{persist();});
        restoring=true;auto root=QJsonDocument::fromJson(take(session_load())).object();archived=root.value("archived").toArray();dark=root.value("dark").toBool(true);serial=root.value("serial").toInt(1);systemTitle=root.value("systemTitle").toBool(false);lineNumbers=root.value("lineNumbers").toBool(true);wrap=root.value("wrap").toBool(true);fontSize=qBound(7,root.value("fontSize").toInt(10),40);{QSignalBlocker a(titleAction),b(numbersAction);titleAction->setChecked(systemTitle);numbersAction->setChecked(lineNumbers);}setWindowFlag(Qt::FramelessWindowHint,!systemTitle);controls->setVisible(!systemTitle);
        for(auto v:root.value("documents").toArray()){
            auto o=v.toObject();if(o["large"].toBool()){restoreMapped(o);continue;}auto path=o["path"].toString(),text=o["text"].toString(),encoding=o["encoding"].toString("UTF-8"),newline=o["newline"].toString("LF");
            auto baseline=QByteArray::fromHex(o["baseline"].toString().toLatin1());bool dirty=o["dirty"].toBool();
            if(!dirty&&!path.isEmpty()){
                QFile f(path);if(f.open(QIODevice::ReadOnly)){auto bytes=f.readAll();auto hash=QCryptographicHash::hash(bytes,QCryptographicHash::Sha256);
                    if(hash!=baseline){QString fresh,enc,nl;if(f.error()==QFileDevice::NoError&&decodeText(bytes,fresh,enc,nl)){text=fresh;encoding=enc;newline=nl;baseline=hash;}}
                }
            }
            add(path,text,o["name"].toString(),dirty,o["cursor"].toInt(),encoding,newline,baseline);current().editor->loadHistory(o["history"].toObject());current().editor->highlight->overrideLanguage=o["syntax"].toString();current().editor->highlight->refresh();
        }
        if(docs.isEmpty()) add();
        stack->setCurrentIndex(qBound(0,root.value("active").toInt(),int(docs.size())-1));restoring=false;theme();updateUi();menuBar()->hide();
    }
protected:
    void dragEnterEvent(QDragEnterEvent *e) override {if(e->mimeData()->hasUrls())e->acceptProposedAction();}
    void dropEvent(QDropEvent *e) override {for(auto url:e->mimeData()->urls())if(url.isLocalFile()&&QFileInfo(url.toLocalFile()).isFile())openPath(url.toLocalFile());e->acceptProposedAction();}
    bool eventFilter(QObject *obj,QEvent *event) override {
        if(historyGraph&&obj==historyGraph->viewport()&&event->type()==QEvent::MouseButtonDblClick){auto *mouse=static_cast<QMouseEvent*>(event);auto *item=historyGraph->itemAt(mouse->position().toPoint());if(item&&item->data(0).isValid()){current().editor->jumpHistory(item->data(0).toInt());return true;}}
        if(QApplication::activeModalWidget())return QMainWindow::eventFilter(obj,event);
        if(event->type()==QEvent::KeyPress){
            auto *key=static_cast<QKeyEvent*>(event);
            if(key->key()==Qt::Key_Alt&&!key->isAutoRepeat()){altPressed=true;return true;}
            else if(key->key()!=Qt::Key_Alt)altPressed=false;
        }else if(event->type()==QEvent::KeyRelease){
            auto *key=static_cast<QKeyEvent*>(event);
            if(key->key()==Qt::Key_Alt&&altPressed&&!key->isAutoRepeat()&&isActiveWindow()){
                altPressed=false;menuVisible=!menuVisible;menuBar()->setVisible(menuVisible);current().editor->setFocus();return true;
            }
        }else if(event->type()==QEvent::MouseButtonPress){
            altPressed=false;
            if(obj==tabs){auto *mouse=static_cast<QMouseEvent*>(event);int index=tabs->tabAt(mouse->position().toPoint());if(index>=0&&mouse->button()==Qt::MiddleButton){emit tabs->tabCloseRequested(index);return true;}}
            if(obj==tabs&&!systemTitle){auto *mouse=static_cast<QMouseEvent*>(event);if(tabs->tabAt(mouse->position().toPoint())<0&&mouse->button()==Qt::LeftButton&&windowHandle()){windowHandle()->startSystemMove();return true;}}
        }
        return QMainWindow::eventFilter(obj,event);
    }
public:
    bool dialogSmoke(){show();return confirmClose(true)==1;}
    void crashFixture(){add({},QString::fromUtf8("unsaved recovery fixture"),"Crash draft",true);show();}
    bool refreshFixture(){for(auto &d:docs)if(d.name=="refresh.txt"&&d.editor->toPlainText()=="new disk text"&&!d.editor->document()->isModified())return true;return false;}
    bool recoveryFixture(){for(auto &d:docs)if(d.name=="Crash draft"&&d.editor->toPlainText()=="unsaved recovery fixture"&&d.editor->document()->isModified())return true;return false;}
    void openArguments(const QStringList &args){for(auto path:args)openPath(path);}
    void activateEditor(){if(isMinimized())setWindowState(windowState()&~Qt::WindowMinimized);show();raise();activateWindow();current().editor->setFocus();}
    bool sparseEditSmoke(){
        QTemporaryFile f;if(!f.open()||!f.resize(3LL*1024*1024*1024))return false;
        qint64 at=2LL*1024*1024*1024;f.seek(at);QByteArray text(pageBytes,'a');if(f.write(text)!=text.size())return false;f.flush();openPath(f.fileName());auto &d=current();if(!loadPage(d,at)||!enablePageEdit(d))return false;
        d.editor->moveCursor(QTextCursor::Start);d.editor->insertPlainText("XYZ");if(!saveMapped(d))return false;
        QFile check(d.path);return check.open(QIODevice::ReadOnly)&&check.size()==3LL*1024*1024*1024+3&&check.seek(at)&&check.read(5)=="XYZaa";
    }
    bool manyLinesSmoke(){
        QElapsedTimer elapsed;elapsed.start();add({},QString("let value = 123; // sample text\n").repeated(300000),"large.rs");
        fprintf(stderr,"300k lines load: %lld ms\n",(long long)elapsed.elapsed());auto *e=current().editor;
        if(e->document()->blockCount()!=300001||!e->toPlainText().endsWith("sample text\n"))return false;
        show();QApplication::processEvents();fprintf(stderr,"300k shown: %lld ms\n",(long long)elapsed.elapsed());e->highlight->overrideLanguage="Rust";auto block=e->document()->findBlockByNumber(290000);e->highlight->viewportAt(block.position());e->highlight->refresh();e->highlight->waitForHighlight();fprintf(stderr,"300k highlighted: %lld ms\n",(long long)elapsed.elapsed());return !block.layout()->formats().isEmpty();
    }
    bool viewportSyntaxSmoke(){
        show();add({},(QString("let value = 123; // ")+QString(1000,'a')+"\n").repeated(9000),"large.rs");auto *e=current().editor;e->highlight->overrideLanguage="Rust";e->highlight->refresh();e->highlight->waitForHighlight();
        if(e->document()->characterCount()<=8*1024*1024)return false;
        auto block=e->document()->findBlockByNumber(8800);e->highlight->viewportAt(block.position());e->highlight->refresh();e->highlight->waitForHighlight();
        if(block.layout()->formats().isEmpty())return false;
        e->highlight->overrideLanguage="Plain Text";e->highlight->refresh();e->highlight->waitForHighlight();
        return block.layout()->formats().isEmpty()&&e->highlight->language=="Plain Text";
    }
    bool syntaxSmoke(){
        show();add({},"{\n  \"name\": \"value\",\n  \"count\": 42\n}","Scratch");auto *e=current().editor;e->highlight->refresh();e->highlight->waitForHighlight();QApplication::processEvents();if(e->highlight->language!="JSON"||e->document()->findBlockByNumber(1).layout()->formats().isEmpty())return false;
        if(qEnvironmentVariableIsSet("MYTED_SYNTAX_SCREENSHOT"))grab().save(qEnvironmentVariable("MYTED_SYNTAX_SCREENSHOT"));
        return true;
    }
    bool historyGraphSmoke(){
        show();add({},"Initial text","History test");auto *e=current().editor;e->moveCursor(QTextCursor::End);e->insertPlainText(" A");e->undo();e->moveCursor(QTextCursor::End);e->insertPlainText(" B");auto *dock=qobject_cast<QDockWidget*>(historyGraph->parentWidget());if(!dock)return false;e->showHistory(dock,historyGraph);QApplication::processEvents();if(qEnvironmentVariableIsSet("MYTED_HISTORY_SCREENSHOT"))grab().save(qEnvironmentVariable("MYTED_HISTORY_SCREENSHOT"));return historyGraph->scene()->items().size()==8;
    }
    bool searchPanelSmoke(){
        show();add({},"cat dog cat","Search test");findReplace(true);if(!searchPanel->isVisible()||!replaceRow->isVisible()||QApplication::activeModalWidget())return false;
        findField->setText("cat");replaceField->setText("fox");countSearch();if(qEnvironmentVariableIsSet("MYTED_SEARCH_SCREENSHOT")){QApplication::processEvents();grab().save(qEnvironmentVariable("MYTED_SEARCH_SCREENSHOT"));}for(auto *b:replaceRow->findChildren<QPushButton*>())if(b->text()=="Replace all")b->click();
        if(current().editor->toPlainText()!="fox dog fox")return false;
        findField->setText("fox");selectButton->click();if(searchPanel->isVisible()||current().editor->extra.size()!=1)return false;
        findReplace(false);if(replaceRow->isVisible())return false;closeSearch();return !searchPanel->isVisible();
    }
    bool pageHistorySmoke(){
        QTemporaryFile f;if(!f.open())return false;QByteArray chunk(1024*1024,'a');for(int i=0;i<33;++i)if(f.write(chunk)!=chunk.size())return false;f.flush();openPath(f.fileName());auto &d=current();if(!enablePageEdit(d))return false;
        auto c=d.editor->textCursor();c.setPosition(0);c.setPosition(1,QTextCursor::KeepAnchor);c.insertText("X");if(!saveMapped(d)||!loadPage(d,pageBytes)||!loadPage(d,0)||!enablePageEdit(d))return false;
        d.editor->undo();if(!d.editor->toPlainText().startsWith("aa"))return false;d.editor->redo();if(!d.editor->toPlainText().startsWith("Xa"))return false;
        if(!loadPage(d,pageBytes))return false;
        auto state=snapshot(d);restoreMapped(state);auto &restored=current();if(!loadPage(restored,0)||!enablePageEdit(restored))return false;restored.editor->undo();return restored.editor->toPlainText().startsWith("aa");
    }
    bool mappedEditSmoke(){
        QTemporaryFile f;if(!f.open())return false;QByteArray chunk(1024*1024,'a');for(int i=0;i<33;++i)if(f.write(chunk)!=chunk.size())return false;f.flush();openPath(f.fileName());auto &d=current();if(!enablePageEdit(d))return false;d.editor->moveCursor(QTextCursor::Start);d.editor->insertPlainText("XYZ");if(loadPage(d,pageBytes))return false;if(!saveMapped(d))return false;QFile check(d.path);if(!check.open(QIODevice::ReadOnly))return false;return check.size()==33LL*1024*1024+3&&check.read(5)=="XYZaa"&&check.seek(check.size()-3)&&check.readAll()=="aaa";
    }
    bool largeSmoke(){QTemporaryFile f;if(!f.open()||!f.resize(qint64(3)*1024*1024*1024))return false;f.seek(8*1024*1024-3);f.write("boundary fixture");f.seek(qint64(2)*1024*1024*1024);f.write("large fixture");f.flush();openPath(f.fileName());auto &d=current();if(!d.largeSize||!d.editor->isReadOnly())return false;if(!findLarge("boundary fixture",true)||d.offset!=8*1024*1024-3)return false;if(!loadPage(d,qint64(2)*1024*1024*1024)||!d.editor->toPlainText().startsWith("large fixture")||d.editor->toPlainText().size()>pageBytes)return false;return findLarge("boundary fixture",true,true)&&current().offset==8*1024*1024-3;}
    bool archiveSmoke(){
        add({},"scratch contents","Scratch",true);if(!renameScratch(stack->currentIndex(),"Named notes"))return false;closeDoc();if(archived.isEmpty())return false;reopenArchived(archived.size()-1);if(current().editor->toPlainText()!="scratch contents"||current().name!="Named notes")return false;
        QTemporaryFile f;if(!f.open())return false;f.write("disk");f.flush();openPath(f.fileName());current().editor->insertPlainText("draft");closeDoc(Keep);openPath(f.fileName());if(current().editor->toPlainText()!="draftdisk")return false;f.seek(0);return f.readAll()=="disk";
    }
    bool interactionSmoke(){
        show();activateWindow();QApplication::processEvents();
        add({},"abc\nabc\nabc","Cursor test",false);auto *ed=current().editor;ed->moveCursor(QTextCursor::Start);
        QKeyEvent down(QEvent::KeyPress,Qt::Key_Down,Qt::ControlModifier|Qt::AltModifier);QApplication::sendEvent(ed,&down);if(ed->extra.size()!=1)return false;
        QKeyEvent key(QEvent::KeyPress,Qt::Key_X,Qt::NoModifier,"x");QApplication::sendEvent(ed,&key);if(ed->toPlainText()!="xabc\nxabc\nabc")return false;
        add({}, "draft","Test draft",true);
        if(confirmClose(false,QMessageBox::Cancel)!=QMessageBox::Cancel)return false;
        if(confirmClose(false,QMessageBox::Discard)!=QMessageBox::Discard)return false;
        add();int before=tabs->count();auto point=tabs->tabRect(tabs->currentIndex()).center();
        QMouseEvent middle(QEvent::MouseButtonPress,point,tabs->mapToGlobal(point),Qt::MiddleButton,Qt::MiddleButton,Qt::NoModifier);QApplication::sendEvent(tabs,&middle);
        if(tabs->count()!=before-1)return false;
        QTemporaryFile file; if(!file.open())return false;file.write("drop fixture");file.flush();
        QMimeData mime;mime.setUrls({QUrl::fromLocalFile(file.fileName())});auto *viewport=current().editor->viewport();
        QDragEnterEvent enter(QPointF(5,5),Qt::CopyAction,&mime,Qt::LeftButton,Qt::NoModifier);QApplication::sendEvent(viewport,&enter);
        QDropEvent drop(QPointF(5,5),Qt::CopyAction,&mime,Qt::LeftButton,Qt::NoModifier);QApplication::sendEvent(viewport,&drop);
        return drop.isAccepted()&&current().editor->toPlainText()=="drop fixture";
    }
    bool layoutSmoke() {
        show();activateWindow();QApplication::processEvents();
        if(menuBar()->isVisible()||!tabs->isVisible())return false;
        auto *editor=current().editor;
        QKeyEvent press(QEvent::KeyPress,Qt::Key_Alt,Qt::AltModifier);
        QKeyEvent release(QEvent::KeyRelease,Qt::Key_Alt,Qt::NoModifier);
        QApplication::sendEvent(editor,&press);QApplication::sendEvent(editor,&release);
        if(!menuBar()->isVisible()||!tabs->isVisible())return false;
        QApplication::sendEvent(editor,&press);QApplication::sendEvent(editor,&release);
        if(menuBar()->isVisible()||!tabs->isVisible())return false;
        int before=tabs->count();
        QKeyEvent newKey(QEvent::KeyPress,Qt::Key_N,Qt::ControlModifier);
        QApplication::sendEvent(current().editor,&newKey);QApplication::processEvents();
        if(tabs->count()!=before+1)return false;
        tabs->setCurrentIndex(0);if(stack->currentIndex()!=0)return false;auto *first=current().editor;tabs->moveTab(0,tabs->count()-1);if(docs.last().editor!=first||stack->widget(stack->count()-1)!=first)return false;
        numbersAction->setChecked(false);if(current().editor->visibleGutterWidth()!=0)return false;
        numbersAction->setChecked(true);if(current().editor->visibleGutterWidth()==0)return false;
        titleAction->setChecked(true);if(windowFlags()&Qt::FramelessWindowHint)return false;
        titleAction->setChecked(false);return bool(windowFlags()&Qt::FramelessWindowHint);
    }
protected:
    void closeEvent(QCloseEvent *e) override { if(persist())e->accept();else if(QMessageBox::question(this,"Recovery failed","Quit without saving recovery data?")==QMessageBox::Yes)e->accept();else e->ignore(); }
};
static int benchmark(){
    Editor e;QString text;for(int i=0;i<100000;++i)text+="A line of plain text with a matching word.\n";
    QElapsedTimer timer;timer.start();e.setPlainText(text);fprintf(stderr,"load ms %lld bytes %lld\n",(long long)timer.elapsed(),(long long)text.toUtf8().size());
    timer.restart();for(int i=0;i<100;++i){e.moveCursor(QTextCursor::End);e.insertPlainText("x");}fprintf(stderr,"100 single edits ms %lld\n",(long long)timer.elapsed());e.setPlainText(text);
    timer.restart();auto matches=e.matches(QRegularExpression("matching"));fprintf(stderr,"search ms %lld matches %lld\n",(long long)timer.elapsed(),(long long)matches.size());
    if(matches.size()!=100000)return 31;
    timer.restart();e.selectMatches(matches.mid(0,1000));matches.clear();QKeyEvent key(QEvent::KeyPress,Qt::Key_X,Qt::NoModifier,"x");QApplication::sendEvent(&e,&key);fprintf(stderr,"1000 edits ms %lld\n",(long long)timer.elapsed());
    if(e.toPlainText().count("matching")!=99000)return 32;
    timer.restart();e.deleteAll(true,false);fprintf(stderr,"1000 deletions ms %lld\n",(long long)timer.elapsed());
    timer.restart();int n=e.replaceAll(QRegularExpression("(matching)"),"$1!",true);fprintf(stderr,"99000 regex replacements ms %lld\n",(long long)timer.elapsed());return n==99000?0:34;
}
static int smoke() {
    Editor e;
    e.setPlainText("one\ntwo\nthree");e.moveCursor(QTextCursor::Start);e.moveCursor(QTextCursor::Down);
    QKeyEvent copyLine(QEvent::KeyPress,Qt::Key_C,Qt::ControlModifier);QKeyEvent cutLine(QEvent::KeyPress,Qt::Key_X,Qt::ControlModifier);
    QApplication::sendEvent(&e,&copyLine);if(QApplication::clipboard()->text()!="two\n"||e.toPlainText()!="one\ntwo\nthree")return 101;
    QApplication::sendEvent(&e,&cutLine);if(e.toPlainText()!="one\nthree"||QApplication::clipboard()->text()!="two\n")return 102;
    e.undo();if(e.toPlainText()!="one\ntwo\nthree")return 103;
    e.clearCursors();e.moveCursor(QTextCursor::End);QApplication::sendEvent(&e,&cutLine);if(e.toPlainText()!="one\ntwo"||QApplication::clipboard()->text()!="three\n")return 104;
    e.clearCursors();e.setPlainText("one\ntwo\nthree");e.moveCursor(QTextCursor::Start);e.addVertical(true);QApplication::sendEvent(&e,&copyLine);if(QApplication::clipboard()->text()!="one\ntwo\n")return 105;
    QApplication::sendEvent(&e,&cutLine);if(e.toPlainText()!="three")return 106;
    e.clearCursors();
    e.setPlainText("abc\ndef");e.moveCursor(QTextCursor::Start);e.addVertical(true);
    QKeyEvent shiftOnly(QEvent::KeyPress,Qt::Key_Shift,Qt::ShiftModifier);QApplication::sendEvent(&e,&shiftOnly);if(e.extra.size()!=1)return 107;
    QKeyEvent selectRight(QEvent::KeyPress,Qt::Key_Right,Qt::ShiftModifier);QApplication::sendEvent(&e,&selectRight);if(e.textCursor().selectedText()!="a"||e.extra.first().selectedText()!="d")return 108;
    QApplication::clipboard()->setText("X\nY");e.pasteAll();if(e.toPlainText()!="Xbc\nYef")return 109;
    e.selectLine();if(!e.textCursor().hasSelection()||!e.extra.first().hasSelection())return 110;
    e.clearCursors();e.setPlainText("a\nb");e.moveCursor(QTextCursor::Start);e.addVertical(true);e.duplicate();if(e.toPlainText()!="a\na\nb\nb")return 111;
    e.clearCursors();
    e.setPlainText("root");e.moveCursor(QTextCursor::End);e.insertPlainText(" A");e.undo();e.moveCursor(QTextCursor::End);e.insertPlainText(" B");auto tree=e.historyJson();if(tree["nodes"].toArray().size()!=3)return 112;e.jumpHistory(1);if(e.toPlainText()!="root A")return 113;e.jumpHistory(2);if(e.toPlainText()!="root B")return 114;{Editor restored;restored.setPlainText("root B");restored.loadHistory(tree);restored.jumpHistory(1);if(restored.toPlainText()!="root A")return 115;}if(tree["nodes"].toArray()[1].toObject()["offset"].toInt(-1)!=4)return 116;e.jumpHistory(1);e.undo();e.redo();if(e.toPlainText()!="root A")return 123;auto cached=e.historyJson();if(cached["nodes"].toArray()[0].toObject()["preferred"].toInt()!=1)return 124;if(e.historyJson()!=cached)return 125;
    {Editor random;random.setPlainText("");QStringList versions{QString()};quint32 seed=42;auto next=[&]{seed=seed*1664525u+1013904223u;return seed;};
    for(int i=0;i<300;++i){auto old=random.toPlainText();auto c=random.textCursor();int pos=int(next()%quint32(old.size()+1));if(pos<old.size()&&old[pos].isLowSurrogate())--pos;c.setPosition(pos);random.setTextCursor(c);
        if(i%3==0&&pos<old.size()){c.movePosition(QTextCursor::NextCharacter,QTextCursor::KeepAnchor);c.removeSelectedText();}else c.insertText(i%2?QString("x"):QString::fromUtf8(QByteArray::fromHex("f09f9880")));
        versions.append(random.toPlainText());if(random.toPlainText()!=random.document()->toRawText().replace(QChar::ParagraphSeparator,'\n'))return 118;
    }
    for(int i=0;i<versions.size();++i){random.jumpHistory(i);if(random.toPlainText()!=versions[i])return 119;}}
    e.setPlainText("hello hello");
    auto c=e.textCursor();c.setPosition(0);e.setTextCursor(c);e.addNext();
    QKeyEvent key(QEvent::KeyPress,Qt::Key_X,Qt::NoModifier,"x");
    QApplication::sendEvent(&e,&key);
    if(e.toPlainText()!="x x") return 11;
    e.undo(); if(e.toPlainText()!="hello hello") return 12;
    e.clearCursors();e.setPlainText("cat12 dog34 cat56");
    auto matches=e.matches(QRegularExpression("cat[0-9]+"));
    if(matches.size()!=2)return 13;
    e.selectMatches(matches);QApplication::sendEvent(&e,&key);
    if(e.toPlainText()!="x dog34 x")return 14;
    QKeyEvent paste(QEvent::KeyPress,Qt::Key_V,Qt::ControlModifier);
    QApplication::clipboard()->setText("!");QApplication::sendEvent(&e,&paste);
    if(e.toPlainText()!="x! dog34 x!")return 15;
    e.clearCursors();e.setPlainText(QString("cat dog ").repeated(100));e.selectMatches(e.matches(QRegularExpression("cat")));e.insertAll("X");
    if(e.toPlainText()!=QString("X dog ").repeated(100)||e.extra.size()!=99)return 41;
    e.insertAll("!");if(e.toPlainText()!=QString("X! dog ").repeated(100))return 42;
    e.clearCursors();e.undo();if(e.toPlainText()!=QString("X dog ").repeated(100))return 43;
    e.undo();if(e.toPlainText()!=QString("cat dog ").repeated(100))return 44;
    e.clearCursors();e.setPlainText(QString("cat dog ").repeated(100));e.selectMatches(e.matches(QRegularExpression("cat")));e.deleteAll(false,false);
    if(e.toPlainText()!=QString(" dog ").repeated(100))return 45;
    e.clearCursors();e.undo();if(e.toPlainText()!=QString("cat dog ").repeated(100))return 46;
    e.setPlainText("a12 b34");if(e.replaceAll(QRegularExpression("([a-z])([0-9]+)"),"$2-$1",true)!=2||e.toPlainText()!="12-a 34-b")return 47;
    e.undo();if(e.toPlainText()!="a12 b34")return 48;
    e.setPlainText("a\nb");if(e.replaceAll(QRegularExpression("^",QRegularExpression::MultilineOption),">",false)!=2||e.toPlainText()!=">a\n>b")return 49;
    e.clearCursors();e.setPlainText("first\nsecond");e.moveCursor(QTextCursor::Start);e.selectLine();if(e.textCursor().selectedText()!=QString("first")+QChar::ParagraphSeparator)return 51;
    e.clearCursors();e.moveCursor(QTextCursor::Start);e.duplicate();if(e.toPlainText()!="first\nfirst\nsecond")return 52;
    e.clearCursors();e.setPlainText(QString("cat dog ").repeated(40000));e.moveCursor(QTextCursor::End);e.insertPlainText("tail");
    if(e.replaceAll(QRegularExpression("cat"),"X",false)!=40000)return 61;
    if(!e.toPlainText().startsWith("X dog "))return 62;
    e.undo();if(!e.toPlainText().startsWith("cat dog ")||!e.toPlainText().endsWith("tail"))return 63;
    e.redo();if(!e.toPlainText().startsWith("X dog "))return 64;
    e.undo();e.undo();if(e.toPlainText().endsWith("tail"))return 65;
    e.redo();e.redo();if(!e.toPlainText().startsWith("X dog ")||!e.toPlainText().endsWith("tail"))return 66;
    e.undo();e.insertPlainText("new");QApplication::processEvents();e.redo();if(e.toPlainText().startsWith("X dog "))return 67;
    e.clearCursors();e.setPlainText("abcdef");QTextCursor a(e.document()),b(e.document());a.setPosition(1);a.setPosition(4,QTextCursor::KeepAnchor);b.setPosition(3);b.setPosition(5,QTextCursor::KeepAnchor);e.selectMatches({a,b});e.insertAll("X");if(e.toPlainText()!="aXf")return 71;
    e.clearCursors();e.setPlainText("a a");e.selectMatches(e.matches(QRegularExpression("a")));QInputMethodEvent ime;ime.setCommitString(QString::fromUtf8(QByteArray::fromHex("e697a5")));QApplication::sendEvent(&e,&ime);if(e.toPlainText()!=QString::fromUtf8(QByteArray::fromHex("e697a520e697a5")))return 72;
    e.clearCursors();e.setPlainText("a\nb");e.selectMatches(e.matches(QRegularExpression("^",QRegularExpression::MultilineOption)));e.insertAll(">");if(e.toPlainText()!=">a\n>b")return 73;
    e.clearCursors();e.setPlainText("a\nb");e.selectAll();e.splitLines();e.insertAll("X");if(e.toPlainText()!="X\nX")return 74;
    e.clearCursors();auto nbsp=QString::fromUtf8(QByteArray::fromHex("61c2a062"));e.setPlainText(nbsp);if(e.toPlainText()!=nbsp)return 81;
    e.clearCursors();auto emoji=QString::fromUtf8(QByteArray::fromHex("f09f9880"));e.setPlainText((emoji+" cat ").repeated(200));e.selectMatches(e.matches(QRegularExpression("cat")));e.insertAll(emoji);if(e.toPlainText()!=(emoji+" "+emoji+" ").repeated(200))return 91;
    e.clearCursors();e.setPlainText(QString("cat "+QString(300,'a')+"\n").repeated(1000));auto original=e.toPlainText();e.selectMatches(e.matches(QRegularExpression("cat")));e.insertAll("X");if(e.toPlainText().count("X")!=1000)return 92;e.undo();if(e.toPlainText()!=original)return 93;
    e.clearCursors();e.setPlainText("a\nb");e.moveCursor(QTextCursor::End);e.insertPlainText(emoji);if(e.toPlainText()!=e.document()->toRawText().replace(QChar::ParagraphSeparator,'\n'))return 94;
    e.undo();if(e.toPlainText()!="a\nb")return 95;e.redo();if(e.toPlainText()!="a\nb"+emoji)return 96;
    auto unicode=QString::fromUtf8(QByteArray::fromHex("65cc8120e697a5e69cace8aa9e20d8a7d984d8b9d8b1d8a8d98ad8a920f09f98800a"));
    for(QString encoding:{"UTF-8","UTF-8 BOM","UTF-16LE","UTF-16BE","UTF-32LE","UTF-32BE"}){
        for(QString newline:{"LF","CRLF","CR"}){
            auto bytes=encodeText(unicode,encoding,newline);QString text,enc,nl;
            if(!decodeText(bytes,text,enc,nl)||enc!=encoding||nl!=newline)return 16;
            text.replace("\r\n","\n");text.replace('\r','\n');if(text!=unicode)return 17;
            if(encodeText(text,enc,nl)!=bytes)return 18;
        }
    }
    QString t,enc,nl;if(decodeText(QByteArray::fromHex("ff"),t,enc,nl))return 19;
    return 0;
}
static void initIconResource(){Q_INIT_RESOURCE(myted);}
extern "C" int run_ui(int argc,char **argv) { QApplication app(argc,argv);app.setApplicationName("MyTed");QFontDatabase::setApplicationEmojiFontFamilies({"Noto Color Emoji"});app.setDesktopFileName("myted");initIconResource();app.setWindowIcon(QIcon(":/myted.svg"));if(qEnvironmentVariableIsSet("MYTED_SMOKE"))return smoke();if(qEnvironmentVariableIsSet("MYTED_BENCH"))return benchmark();auto state=qEnvironmentVariable("XDG_STATE_HOME");if(state.isEmpty())state=QDir::homePath()+"/.local/state";
    if(!QFileInfo::exists(state+"/myted")&&QFileInfo::exists(state+"/mytext"))QDir().rename(state+"/mytext",state+"/myted");
    QDir().mkpath(state+"/myted");QLockFile lock(state+"/myted/session.lock");
    auto endpoint=state+"/myted/instance.sock";
    if(!lock.tryLock(0)){
        QLocalSocket client;client.connectToServer(endpoint);
        if(client.waitForConnected(1000)){
            QJsonArray paths;for(auto path:app.arguments().mid(1))paths.append(QFileInfo(path).absoluteFilePath());
            auto payload=QJsonDocument(paths).toJson(QJsonDocument::Compact)+"\n";client.write(payload);client.flush();
            if(client.waitForBytesWritten(1000)||client.bytesToWrite()==0)return 0;
        }
        QMessageBox::warning(nullptr,"MyTed","MyTed is already running, or its recovery folder is unavailable.");return 2;
    }
    Window w;if(qEnvironmentVariableIsSet("MYTED_PAGE_HISTORY_SMOKE"))return w.pageHistorySmoke()?0:126;if(qEnvironmentVariableIsSet("MYTED_MANY_LINES_SMOKE"))return w.manyLinesSmoke()?0:122;if(qEnvironmentVariableIsSet("MYTED_VIEWPORT_SYNTAX_SMOKE"))return w.viewportSyntaxSmoke()?0:121;if(qEnvironmentVariableIsSet("MYTED_SYNTAX_SMOKE"))return w.syntaxSmoke()?0:120;if(qEnvironmentVariableIsSet("MYTED_HISTORY_SMOKE"))return w.historyGraphSmoke()?0:117;if(qEnvironmentVariableIsSet("MYTED_SEARCH_SMOKE"))return w.searchPanelSmoke()?0:99;if(qEnvironmentVariableIsSet("MYTED_SPARSE_EDIT_SMOKE"))return w.sparseEditSmoke()?0:98;if(qEnvironmentVariableIsSet("MYTED_MAPPED_EDIT_SMOKE"))return w.mappedEditSmoke()?0:97;if(qEnvironmentVariableIsSet("MYTED_LARGE_SMOKE"))return w.largeSmoke()?0:85;if(qEnvironmentVariableIsSet("MYTED_ARCHIVE_SMOKE"))return w.archiveSmoke()?0:84;if(qEnvironmentVariableIsSet("MYTED_INTERACTION_SMOKE"))return w.interactionSmoke()?0:83;if(qEnvironmentVariableIsSet("MYTED_REFRESH_CHECK"))return w.refreshFixture()?0:82;if(qEnvironmentVariableIsSet("MYTED_DIALOG_SCREENSHOT"))return w.dialogSmoke()?0:55;if(qEnvironmentVariableIsSet("MYTED_RECOVERY_CHECK"))return w.recoveryFixture()?0:33;if(qEnvironmentVariableIsSet("MYTED_CRASH_FIXTURE")){w.crashFixture();return app.exec();}if(qEnvironmentVariableIsSet("MYTED_LAYOUT_SMOKE"))return w.layoutSmoke()?0:21;
    QLocalServer server;server.setSocketOptions(QLocalServer::UserAccessOption);QLocalServer::removeServer(endpoint);
    if(server.listen(endpoint))QObject::connect(&server,&QLocalServer::newConnection,&w,[&]{
        while(auto *socket=server.nextPendingConnection()){
            QObject::connect(socket,&QLocalSocket::disconnected,socket,&QObject::deleteLater);
            auto receive=[socket,&w]{
                if(socket->bytesAvailable()>1024*1024){socket->disconnectFromServer();return;}
                if(!socket->canReadLine())return;
                auto doc=QJsonDocument::fromJson(socket->readLine());if(doc.isArray()){QStringList paths;for(auto v:doc.array())if(v.isString())paths<<v.toString();w.openArguments(paths);w.activateEditor();}
                socket->disconnectFromServer();
            };
            QObject::connect(socket,&QLocalSocket::readyRead,&w,receive);receive();
        }
    });
    w.openArguments(app.arguments().mid(1));w.show();
    if(qEnvironmentVariableIsSet("MYTED_SCREENSHOT")) {
        QTimer::singleShot(100,&w,[&]{w.grab().save(qEnvironmentVariable("MYTED_SCREENSHOT"));app.quit();});
    }
    return app.exec(); }
