// Private members of MyTed's Window. Workers never touch the live workspace.
#ifdef MYTED_QA_FIXTURES
    int fileTestDelay=0;
#else
    static constexpr int fileTestDelay=0;
#endif
    static QThreadPool *filePool(){
        static QThreadPool pool;
        pool.setMaxThreadCount(2);
        return &pool;
    }
    struct PreparedRoot {
        std::unique_ptr<QTextDocument> document;
        std::unique_ptr<void,decltype(&history_free)> history{history_new(),history_free};
        bool prepare(QString text){
            // QTextDocument is reentrant. All layout and editing occur on
            // one thread at a time, with no widget attached during creation.
            document=std::make_unique<QTextDocument>();
            document->setDocumentLayout(new QPlainTextDocumentLayout(document.get()));
            document->setUndoRedoEnabled(false);
            document->setPlainText(text.replace(QChar::LineSeparator,'\n'));
            document->setModified(false);
            auto raw=document->toRawText();
            raw.replace(QChar::ParagraphSeparator,'\n');
            const int cursor[]={0,0};
            const auto time=QDateTime::currentDateTime().toString(Qt::ISODateWithMs).toUtf8();
            const bool ready=history_record(history.get(),raw.utf16(),raw.size(),-1,0,raw.size(),time.constData(),cursor,1);
            document->moveToThread(nullptr);
            return ready;
        }
        void preparePage(void *job){
            size_t len=0;
            const auto *bytes=mapped_job_text(job,&len);
            if(!bytes)return;
            // Attaching a fresh plain-text layout reshapes giant rows on the
            // GUI thread. Keep the editor's lazy layout for those frames.
            const QByteArrayView raw(bytes,qsizetype(len));
            for(qsizetype at=0;at<raw.size();){
                const auto next=raw.indexOf('\n',at);
                if((next<0?raw.size():next)-at>8192)return;
                if(next<0)break;
                at=next+1;
            }
            if(prepare(QString::fromUtf8(bytes,qsizetype(len))))
                mapped_job_prepared(job);
            else document.reset();
        }
        bool install(Editor *owner){
            if(!document)return false;
            owner->installRoot(document.release(),history.release(),nullptr,{});
            return true;
        }
    };
    struct OpenFile : PreparedRoot {
        QString path,preview;
        QJsonObject meta;
        QByteArray stamp;
        std::unique_ptr<void,decltype(&pager_free)> pager{pager_new(),pager_free};
        std::atomic_bool canceled{false},previewReady{false};

        void read(int delay){
            if(delay)QThread::msleep(delay);
            if(canceled)return;
            const auto name=path.toUtf8();
            stamp=take(file_stamp(name.constData()));
            meta=object(file_read(name.constData()));
            if(canceled||meta.contains("error"))return;
            if(meta["large"].toBool()){
                meta=object(pager_run(pager.get(),name.constData(),0,history.get()));
                if(meta.contains("error"))return;
                meta["large"]=true;
            }
            auto text=meta.take("text").toString();
            if(text.size()>65536){
                preview=text.left(512).section('\n',0,3).left(240);
                previewReady=true;
                if(delay)QThread::msleep(delay);
            }
            if(canceled)return;
            if(!prepare(std::move(text)))meta["error"]="Unable to initialize undo history";
            if(stamp.isEmpty()||stamp!=take(file_stamp(name.constData())))
                meta["error"]="File changed while opening";
        }
    };
    QStringList openQueue;
    bool opening=false;
    void queueFiles(const QStringList &paths){
        for(const auto &path:paths)if(!path.isEmpty())openQueue.append(path);
        if(!opening)nextFile();
    }
    void nextFile(){
        if(openQueue.isEmpty()){opening=false;return;}
        opening=true;
        const auto requested=openQueue.takeFirst();
        const QPointer<Editor> anchor=current().editor;
        const auto revision=anchor->document()->revision();
        auto job=std::make_shared<OpenFile>();
        auto *progress=new QProgressDialog(tr("Opening file…"),tr("Cancel"),0,0,this);
        progress->setAttribute(Qt::WA_ShowWithoutActivating);
        progress->setWindowModality(Qt::NonModal);
        progress->setAutoClose(false);
        connect(progress,&QProgressDialog::canceled,this,[job]{job->canceled=true;});
        auto *ticker=new QTimer(progress);
        connect(ticker,&QTimer::timeout,progress,[job,progress,ticker]{
            if(!job->previewReady||job->canceled)return;
            ticker->stop();
            auto *label=new QLabel(job->preview,progress);
            label->setTextFormat(Qt::PlainText);
            label->setWordWrap(true);
            label->setMaximumWidth(460);
            progress->setLabel(label);
        });
        ticker->start(24);
        progress->show();
        auto finish=[=]{
            progress->hide();progress->deleteLater();
            QTimer::singleShot(0,this,[this]{nextFile();});
            if(job->canceled)return;
            if(job->path.isEmpty()){notify(job->meta["error"].toString(),10000);return;}
            auto existing=object(file_lookup(model.get(),job->path.toUtf8().constData()));
            const bool focus=anchor&&current().editor==anchor&&anchor->document()->revision()==revision;
            if(existing.contains("focus")){
                if(focus){stack->setCurrentIndex(existing["focus"].toInt());updateUi();schedule(true);}
                return;
            }
            if(existing.contains("archive")){if(focus)reopenArchived(existing["archive"].toInt());return;}
            if(job->meta.contains("error")){notify(job->meta["error"].toString(),10000);return;}
            if(!job->document)return;
            auto *previous=stack->currentWidget();
            auto editor=std::make_unique<Editor>();
            auto &meta=job->meta;
            const bool paged=meta["large"].toBool();
            editor->installRoot(job->document.release(),job->history.release(),
                                paged?job->pager.release():nullptr,job->path);
            if(paged)installLarge(job->path,0,meta,std::move(editor),true);
            else{
                add(job->path,{},QFileInfo(job->path).fileName(),false,0,
                    meta["encoding"].toString(),meta["newline"].toString(),
                    QByteArray::fromHex(meta["baseline"].toString().toLatin1()),std::move(editor),{},true);
                current().editor->highlight->refresh();
            }
            if(!focus&&previous){stack->setCurrentWidget(previous);current().editor->setFocus();updateUi();}
        };
        auto *resolve=new QFutureWatcher<void>(this);
        connect(resolve,&QFutureWatcher<void>::finished,this,[=]{
            resolve->deleteLater();
            if(job->canceled||job->path.isEmpty()||
               !object(file_lookup(model.get(),job->path.toUtf8().constData())).isEmpty()){
                finish();return;
            }
            auto *reader=new QFutureWatcher<void>(this);
            connect(reader,&QFutureWatcher<void>::finished,this,[reader,finish]{reader->deleteLater();finish();});
            reader->setFuture(QtConcurrent::run(filePool(),[job,delay=fileTestDelay]{job->read(delay);}));
        });
        resolve->setFuture(QtConcurrent::run(filePool(),[job,requested]{
            job->meta=object(file_resolve(requested.toUtf8().constData()));
            job->path=job->meta["path"].toString();
        }));
    }

    QHash<Editor*,bool> namedWrites;
    void saveNamed(Editor *editor,bool normalize=false,bool overwrite=false,bool closeAfter=false){
        if(namedWrites.contains(editor)){namedWrites[editor]=true;return;}
        int index=0;
        while(index<docs.size()&&docs[index].editor!=editor)++index;
        if(index==docs.size())return;
        const auto view=editor->view();
        const auto revision=editor->document()->revision();
        auto job=std::shared_ptr<void>(named_write_new(model.get(),index,view.history,
                                      view.dirty||normalize||overwrite),named_write_free);
        if(!job){notify("Unable to capture save revision");return;}
        namedWrites.insert(editor,false);
        const QPointer<Editor> owner(editor);
        auto *progress=new QProgressDialog(tr("Saving %1…").arg(docs[index].name),{},0,0,this);
        progress->setCancelButton(nullptr);
        progress->setWindowModality(Qt::NonModal);
        progress->setAttribute(Qt::WA_ShowWithoutActivating);
        progress->show();
        auto *watcher=new QFutureWatcher<void>(this);
        connect(watcher,&QFutureWatcher<void>::finished,this,[=]{
            watcher->deleteLater();progress->hide();progress->deleteLater();
            const bool repeat=namedWrites.take(editor);
            if(!owner||owner->retired())return;
            for(int i=0;i<docs.size();++i)if(docs[i].editor==editor){
                auto result=object(named_write_finish(job.get(),model.get(),i,editor->view().history));
                if(result.contains("error")){notify(result["error"].toString(),10000);return;}
                if(result["normalize"].toBool()||result["conflict"].toBool()){
                    if(current().editor!=editor||editor->document()->revision()!=revision){
                        notify(tr("Save %1 again to confirm disk changes").arg(docs[i].name));return;
                    }
                    const bool conflict=result["conflict"].toBool();
                    const auto answer=conflict?
                        QMessageBox::warning(this,"File changed","The file on disk has changed or was removed. Overwrite it with this document?",
                                             QMessageBox::Yes|QMessageBox::Cancel,QMessageBox::Cancel):
                        QMessageBox::question(this,"Mixed line endings","Normalize mixed line endings to LF when saving?",
                                              QMessageBox::Yes|QMessageBox::Cancel,QMessageBox::Cancel);
                    if(answer==QMessageBox::Yes&&owner&&current().editor==editor&&editor->document()->revision()==revision)
                        saveNamed(editor,true,conflict,closeAfter);
                    return;
                }
                if(result["unchanged"].toBool()){
                    if(repeat&&editor->document()->isModified())saveNamed(editor);
                    return;
                }
                docs[i].newline=result["newline"].toString();
                editor->acceptNamedWrite(result["clean"].toBool());
                updateUi();schedule();
                if(editor->document()->isModified()&&repeat)saveNamed(editor,false,false,closeAfter);
                else if(current().editor==editor&&!editor->document()->isModified()&&closeAfter)closeDoc();
                return;
            }
        });
        watcher->setFuture(QtConcurrent::run(filePool(),[job,normalize,overwrite,delay=fileTestDelay]{
            if(delay)QThread::msleep(delay);
            named_write_run(job.get(),normalize,overwrite);
        }));
    }
