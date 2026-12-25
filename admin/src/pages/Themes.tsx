import { useEffect, useState } from 'react';
import { PageContainer, ProCard } from '@ant-design/pro-components';
import { Alert, Button, Empty, Space, Spin, Tag, Typography } from 'antd';
import { Link } from 'react-router-dom';
import { get, message as text } from '../api';

interface Listed { name: string; title: string; version?: string; parent?: string; active: boolean; has_draft: boolean; error?: string }

export default function Themes() {
    const [themes, setThemes] = useState<Listed[]>();
    const [error, setError] = useState('');
    useEffect(() => {
        get<Listed[]>('v1/admin/themes').then(setThemes, (e) => setError(text(e)));
    }, []);
    if (error) return <PageContainer title="Giao diện"><Alert type="error" title={error} /></PageContainer>;
    if (!themes) return <Spin style={{ display: 'block', margin: '80px auto' }} />;
    return (
        <PageContainer title="Giao diện" subTitle="Mỗi theme là một thư mục trong themes/ trên máy chủ">
            {themes.length === 0 && <Empty description="Chưa có theme nào" />}
            <ProCard ghost gutter={[16, 16]} wrap>
                {themes.map((t) => (
                    <ProCard key={t.name} colSpan={{ xs: 24, md: 12, xl: 8 }} variant="outlined" title={t.title}
                        extra={<Space size={4}>{t.active && <Tag color="green">Đang dùng</Tag>}{t.has_draft && <Tag color="gold">Có bản nháp</Tag>}</Space>}>
                        <Typography.Paragraph type="secondary">
                            {t.name}{t.version && ` · bản ${t.version}`}{t.parent && ` · dựa trên ${t.parent}`}
                        </Typography.Paragraph>
                        {t.error ? <Alert type="error" title="Theme bị lỗi" description={t.error} /> : (
                            <Link to={`/content/themes/${t.name}`}><Button type={t.active ? 'primary' : 'default'}>{t.active ? 'Chỉnh sửa' : 'Xem thử và chỉnh'}</Button></Link>
                        )}
                    </ProCard>
                ))}
            </ProCard>
        </PageContainer>
    );
}
